//! This module decides which chunks to load or generate and when each
//! generation stage can run.
//!
//! When a player walks toward the edge of the loaded world, the chunks ahead
//! of them need terrain. Some of that work reaches beyond the player's view.
//! For example, building the surface of a chunk requires biome data from its
//! eight neighbors. The scheduler can request just the missing stages in
//! those neighbors without generating eight more full chunks.
//!
//! # Scheduling a stage
//!
//! A generation task represents a chunk at a particular stage. The
//! dependency graph determines which tasks can run and the priority queue
//! chooses among them. A change in player position can change the order of
//! the queue without changing the dependencies between stages.
//!
//! A task can have all its dependencies satisfied while another worker still
//! holds a chunk it needs. The scheduler sets that task aside until the chunk
//! returns. The scheduler can then dispatch work elsewhere in the world.
//!
//! # Sharing chunks between workers
//!
//! The scheduler moves the chunks a stage may write into a [`Cache`] for
//! the worker. For the surface stage it copies the neighboring biomes and
//! moves only the center chunk. Two surface tasks can then read the same
//! neighbor's biomes while each writes its own terrain.
//!
//! A worker returns the cache after advancing the stage. The scheduler
//! updates every affected [`ChunkHolder`] because work on a neighboring chunk
//! can also have advanced its stage. Once a full chunk becomes available to
//! gameplay, the level can include its position in the [region map](crate::region).

use super::channel::LevelChange;
use super::chunk_holder::ChunkHolder;
use super::chunk_state::{Chunk, StagedChunkEnum};
use super::dag::{DAG, EdgeKey, Node, NodeKey};
use super::generation_cache::{Cache, SurfaceBiomeNeighborhood};
use super::worker_logic::{ChunkWrite, RecvChunk, io_read_work, io_write_work};
use super::{
    ChunkLevel, ChunkListener, ChunkLoading, ChunkPos, HashMapType, HashSetType, IOLock,
    LevelChannel,
};
use crate::chunk::io::Dirtiable;
use crate::level::{Level, LoadedChunkChange, LoadedChunkChanges, SyncChunk};
use dashmap::DashMap;
use pumpkin_config::lighting::LightingEngineConfig;
use pumpkin_scheduler::{CpuExecutor, CpuWorkClass};
use pumpkin_util::math::vector2::Vector2;
use rustc_hash::FxBuildHasher;
use slotmap::Key;
use std::cmp::{Ordering, max};
use std::collections::{BinaryHeap, HashMap};
use std::mem::swap;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::thread;
use std::time::{Duration, Instant};
use tracing::{debug, error, info, trace, warn};

/// Minimum time between the dependency garbage collections that level changes cause. Level
/// changes arrive per ticket change, so this batches them to one tick.
const DEPENDENCY_GC_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct TaskPriority {
    eff_level: i8,
    rev_stage: u8,
    x: i32,
    z: i32,
}

pub(crate) struct TaskHeapNode(TaskPriority, NodeKey);
impl PartialEq for TaskHeapNode {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
impl TaskHeapNode {
    #[cfg(test)]
    pub(crate) const fn node_key(&self) -> NodeKey {
        self.1
    }
}
impl Eq for TaskHeapNode {}
impl PartialOrd for TaskHeapNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for TaskHeapNode {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.cmp(&other.0).reverse()
    }
}

enum BlockedStage {
    CallbackUnavailable(Instant),
    MissingBiome(Box<str>),
    FailedNoise(std::sync::Weak<crate::generation::generator::WorldGenerator>),
}

/// Tracks the generation tasks and chunk data for one level.
///
/// [`Self::create`] starts a dedicated thread that owns the dependency graph,
/// queue, and chunk holders. I/O tasks and generation workers send results
/// back to that thread. Only the scheduling thread updates the graph when a
/// task finishes or a loading ticket changes.
pub struct GenerationSchedule {
    queue: BinaryHeap<TaskHeapNode>,
    graph: DAG,

    last_level: ChunkLevel,
    last_high_priority: Vec<ChunkPos>,
    send_level: Arc<LevelChannel>,

    scheduled_ticks: crate::level::ScheduledChunks,
    public_chunk_map: Arc<DashMap<Vector2<i32>, SyncChunk, FxBuildHasher>>,
    loaded_chunk_changes: Arc<LoadedChunkChanges>,
    regions: Arc<crate::region::RegionDirectory>,
    chunk_map: HashMap<ChunkPos, ChunkHolder>,
    unload_chunks: HashSetType<ChunkPos>,

    /// Tasks whose dependencies are complete but whose chunks are still
    /// on disk or in another worker's cache.
    waiting_for_chunks: HashSetType<NodeKey>,
    /// Reverse index from one currently-missing neighbor chunk to parked tasks waiting on it.
    waiters_by_pos: HashMapType<ChunkPos, Vec<NodeKey>>,
    // Retain the last valid stage until the missing biome or failed generator changes.
    blocked_stages: HashMapType<NodeKey, BlockedStage>,

    io_lock: IOLock,
    running_task_count: u16,
    running_gen_count: u16,
    max_in_flight: u16,
    queue_dirty: bool,
    high_priority_dirty: bool,
    last_queue_sort: Instant,
    closing: bool,
    /// A level change lowered a target stage, so some dependencies may no longer be needed.
    dependency_gc_pending: bool,
    last_dependency_gc: Instant,
    recv_chunk: crossbeam::channel::Receiver<(ChunkPos, RecvChunk)>,
    io_read: tokio::sync::mpsc::Sender<Vec<ChunkPos>>,
    io_write: tokio::sync::mpsc::Sender<ChunkWrite>,
    send_chunk: crossbeam::channel::Sender<(ChunkPos, RecvChunk)>,
    listener: Arc<ChunkListener>,
    lighting_config: LightingEngineConfig,
    last_unload: std::time::Instant,
    generation_executor: CpuExecutor,
}

impl GenerationSchedule {
    // Replacing the chunk at an occupied position leaves the region map
    // unchanged, but the world still needs to activate the new instance.
    fn publish_chunk(&self, pos: ChunkPos, chunk: &SyncChunk) -> Option<SyncChunk> {
        let previous = self.public_chunk_map.insert(pos, chunk.clone());
        if chunk.block_ticks.has_ticks() || chunk.fluid_ticks.has_ticks() {
            self.scheduled_ticks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(pos);
        }
        match &previous {
            Some(old) if Arc::ptr_eq(old, chunk) => return previous,
            Some(_) => self.loaded_chunk_changes.invalidate_source(),
            None => self.regions.chunk_changed(pos),
        }
        self.loaded_chunk_changes
            .push(LoadedChunkChange::Loaded(pos));
        previous
    }

    fn unpublish_chunk(&self, pos: ChunkPos, watched: impl FnOnce() -> bool) -> Option<SyncChunk> {
        let removed = self.public_chunk_map.remove(&pos).map(|(_, chunk)| chunk);
        if removed.is_some() {
            if watched() {
                self.loaded_chunk_changes.invalidate_source();
            }
            self.regions.chunk_changed(pos);
            self.loaded_chunk_changes
                .push(LoadedChunkChange::Unloaded(pos));
        }
        removed
    }

    pub fn create(
        io_read_thread_count: usize,
        level: Arc<Level>,
        level_channel: Arc<LevelChannel>,
        listener: Arc<ChunkListener>,
        thread_tracker: &mut Vec<thread::JoinHandle<()>>,
    ) {
        let (send_chunk, recv_chunk) = crossbeam::channel::unbounded();

        let (send_read_io, recv_read_io) = tokio::sync::mpsc::channel(io_read_thread_count + 5);
        let recv_read_io = Arc::new(tokio::sync::Mutex::new(recv_read_io));

        let (send_write_io, recv_write_io) = tokio::sync::mpsc::channel(500);

        let io_lock = level.io_lock.clone();

        for _ in 0..io_read_thread_count {
            level.chunk_system_tasks.spawn(io_read_work(
                recv_read_io.clone(),
                send_chunk.clone(),
                level.clone(),
                io_lock.clone(),
            ));
        }

        level
            .chunk_system_tasks
            .spawn(io_write_work(recv_write_io, level.clone()));

        let cpus = thread::available_parallelism().map_or(1, std::num::NonZero::get);
        let generation_executor = CpuExecutor::shared(CpuWorkClass::Generation)
            .expect("Failed to start chunk generation workers");
        // Match `CpuExecutor`'s idle generation pool (`cpus - 1`) without building a deep
        // FIFO backlog that would defeat priority ordering and hold extra 3x3 write locks.
        let max_in_flight = cpus.saturating_sub(1).clamp(2, 32) as u16;

        let level_sched = level;
        let lighting_config = level_sched.lighting_config;
        let handle = thread::Builder::new()
            .name("Schedule".to_string())
            .spawn(move || {
                let scheduler = Self {
                    queue: BinaryHeap::new(),
                    graph: DAG::default(),
                    last_level: ChunkLevel::default(),
                    last_high_priority: Vec::new(),
                    send_level: level_channel,
                    scheduled_ticks: level_sched.scheduled_chunks.clone(),
                    public_chunk_map: level_sched.loaded_chunks.clone(),
                    loaded_chunk_changes: level_sched.loaded_chunk_changes.clone(),
                    regions: level_sched.regions.clone(),
                    unload_chunks: HashSetType::default(),
                    waiting_for_chunks: HashSetType::default(),
                    waiters_by_pos: HashMapType::default(),
                    blocked_stages: HashMapType::default(),
                    io_lock,
                    running_task_count: 0,
                    running_gen_count: 0,
                    max_in_flight,
                    queue_dirty: false,
                    high_priority_dirty: false,
                    last_queue_sort: Instant::now(),
                    closing: false,
                    dependency_gc_pending: false,
                    last_dependency_gc: Instant::now(),
                    recv_chunk,
                    io_read: send_read_io,
                    io_write: send_write_io,
                    send_chunk,
                    listener,
                    chunk_map: HashMap::default(),
                    lighting_config,
                    last_unload: std::time::Instant::now(),
                    generation_executor,
                };
                scheduler.work(&level_sched);
            })
            .expect("Failed to spawn Scheduler Thread");

        thread_tracker.push(handle);
    }

    fn apply_lighting_override(&self, chunk: &SyncChunk) {
        match self.lighting_config {
            LightingEngineConfig::Full => {
                let mut engine = chunk
                    .light_engine
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                for section in &mut engine.block_light {
                    section.fill(15);
                }
                for section in &mut engine.sky_light {
                    section.fill(15);
                }
                chunk.dirty.store(true, Relaxed);
            }
            LightingEngineConfig::Dark => {
                let mut engine = chunk
                    .light_engine
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                for section in &mut engine.block_light {
                    section.fill(0);
                }
                for section in &mut engine.sky_light {
                    section.fill(0);
                }
                chunk.dirty.store(true, Relaxed);
            }
            LightingEngineConfig::Default => {}
        }
    }

    pub(crate) fn calc_priority(
        last_level: &ChunkLevel,
        last_high_priority: &[ChunkPos],
        pos: ChunkPos,
        stage: StagedChunkEnum,
    ) -> TaskPriority {
        let stage_radius = match stage {
            StagedChunkEnum::Full => 0,
            StagedChunkEnum::Spawn => 1,
            StagedChunkEnum::Lighting => 2,
            StagedChunkEnum::Features => 3,
            StagedChunkEnum::Carvers
            | StagedChunkEnum::Surface
            | StagedChunkEnum::Noise
            | StagedChunkEnum::StructureReferences
            | StagedChunkEnum::StructureStart => 4,
            StagedChunkEnum::Biomes | StagedChunkEnum::Empty | StagedChunkEnum::None => 5,
        };
        let rev_stage = u8::MAX - (stage as u8);
        let base_level = *last_level.get(&pos).unwrap_or(&ChunkLoading::MAX_LEVEL);
        if base_level == ChunkLoading::MAX_LEVEL {
            let is_outer_dep = matches!(stage, StagedChunkEnum::Empty | StagedChunkEnum::Biomes)
                && (-1..=1)
                    .any(|dx| (-1..=1).any(|dz| last_level.contains_key(&pos.add_raw(dx, dz))));
            let eff_level = if is_outer_dep {
                ChunkLoading::MAX_LEVEL - stage_radius
            } else {
                127
            };
            return TaskPriority {
                eff_level,
                rev_stage,
                x: pos.x,
                z: pos.y,
            };
        }
        let eff_level = base_level.saturating_sub(stage_radius);
        if !last_high_priority.is_empty() {
            for i in last_high_priority {
                let dst = max((i.x - pos.x).abs(), (i.y - pos.y).abs());
                if dst <= StagedChunkEnum::FULL_RADIUS
                    && stage <= StagedChunkEnum::FULL_DEPENDENCIES[dst as usize]
                {
                    return TaskPriority {
                        eff_level: eff_level
                            .saturating_sub(100)
                            .saturating_add((dst as i8).saturating_sub(stage_radius).max(0)),
                        rev_stage,
                        x: pos.x,
                        z: pos.y,
                    };
                }
            }
        }
        TaskPriority {
            eff_level,
            rev_stage,
            x: pos.x,
            z: pos.y,
        }
    }

    fn maybe_sort_queue(&mut self) {
        const QUEUE_SORT_INTERVAL: Duration = Duration::from_millis(200);
        if !self.queue_dirty {
            return;
        }
        if self.high_priority_dirty
            || self.queue.len() <= 512
            || self.last_queue_sort.elapsed() >= QUEUE_SORT_INTERVAL
        {
            self.sort_queue();
            self.queue_dirty = false;
            self.high_priority_dirty = false;
            self.last_queue_sort = Instant::now();
        }
    }

    fn sort_queue(&mut self) {
        if self.queue.is_empty() {
            return;
        }
        let graph = &self.graph;
        let last_level = &self.last_level;
        let last_high_priority = &self.last_high_priority;
        let tasks: Vec<_> = self
            .queue
            .drain()
            .filter_map(|mut i| {
                let node = graph.nodes.get(i.1)?;
                i.0 = Self::calc_priority(last_level, last_high_priority, node.pos, node.stage);
                Some(i)
            })
            .collect();
        self.queue = BinaryHeap::from(tasks);
    }

    fn release_guest_waiters(&mut self, level: &Level) {
        let callbacks = level.coordinator.callback_jobs();
        let current = level.world_gen_snapshot();
        let mut urgent = HashSetType::default();
        self.listener.cancel_guest_requests(|pos| {
            let mut pending = vec![(pos, StagedChunkEnum::Full)];
            let mut needed = HashMapType::default();
            let mut ready = Vec::new();
            while let Some((pos, target)) = pending.pop() {
                let Some(holder) = self.chunk_map.get(&pos) else {
                    continue;
                };
                if holder.refused || callbacks.contains(&holder.occupied) {
                    return true;
                }
                let previous = needed.entry(pos).or_insert(holder.current_stage);
                if *previous >= target {
                    continue;
                }
                if *previous == holder.current_stage && holder.occupied.is_null() {
                    let next = holder.tasks[holder.current_stage as usize + 1];
                    if self.graph.nodes.get(next).is_some_and(|node| node.in_queue) {
                        ready.push(next);
                    }
                }
                let first = *previous as u8 + 1;
                *previous = target;
                // A disk read can satisfy every outstanding stage. Check the
                // remaining dependencies once we know which stages were saved.
                let Some(pinned) = &holder.generator else {
                    continue;
                };
                let snapshot = current.for_stage(pinned.clone());
                for i in first..=target as u8 {
                    let stage = StagedChunkEnum::from(i);
                    if snapshot.generator.requires_guest_callback(stage) {
                        return true;
                    }
                    Self::add_neighbors(&mut pending, pos, stage);
                }
            }
            urgent.extend(ready);
            false
        });
        if !urgent.is_empty() && self.running_task_count < self.max_in_flight + 64 {
            let mut tasks = std::mem::take(&mut self.queue).into_vec();
            for task in &mut tasks {
                if urgent.contains(&task.1) {
                    task.0.eff_level = i8::MIN;
                }
            }
            self.queue = BinaryHeap::from(tasks);
        }
    }

    /// Recovers runnable tasks when the queue is empty and no worker
    /// can return a result that would put them back in the queue.
    fn restore_ready_tasks(
        graph: &mut DAG,
        queue: &mut BinaryHeap<TaskHeapNode>,
        chunk_map: &HashMap<ChunkPos, ChunkHolder>,
        last_level: &ChunkLevel,
        last_high_priority: &[ChunkPos],
        waiting_for_chunks: &HashSetType<NodeKey>,
        blocked_stages: &HashMapType<NodeKey, BlockedStage>,
    ) -> usize {
        debug_assert!(queue.is_empty());

        let mut to_drop = Vec::new();
        let mut ready = Vec::new();

        for (key, node) in &graph.nodes {
            if node.stage == StagedChunkEnum::None
                || node.in_flight
                || waiting_for_chunks.contains(&key)
                || blocked_stages.contains_key(&key)
            {
                continue;
            }

            let Some(holder) = chunk_map.get(&node.pos) else {
                to_drop.push(key);
                continue;
            };

            let effective_target = holder.target_stage.max(holder.dependency_stage);
            if holder.current_stage >= node.stage
                || holder.tasks[node.stage as usize] != key
                || node.stage > effective_target
            {
                to_drop.push(key);
                continue;
            }

            if node.in_degree == 0 && !node.in_queue {
                ready.push((key, node.pos, node.stage));
            }
        }

        for key in to_drop {
            let Some(old) = graph.nodes.remove(key) else {
                continue;
            };
            let mut edge = old.edge;
            while !edge.is_null() {
                let Some(cur) = graph.edges.remove(edge) else {
                    break;
                };
                if let Some(target_node) = graph.nodes.get_mut(cur.to)
                    && target_node.in_degree > 0
                {
                    target_node.in_degree -= 1;
                    if target_node.in_degree == 0 && !target_node.in_queue && !target_node.in_flight
                    {
                        target_node.in_queue = true;
                        queue.push(TaskHeapNode(
                            Self::calc_priority(
                                last_level,
                                last_high_priority,
                                target_node.pos,
                                target_node.stage,
                            ),
                            cur.to,
                        ));
                    }
                }
                edge = cur.next;
            }
        }

        for (key, pos, stage) in ready {
            if let Some(node) = graph.nodes.get_mut(key)
                && node.in_degree == 0
                && !node.in_queue
            {
                node.in_queue = true;
                queue.push(TaskHeapNode(
                    Self::calc_priority(last_level, last_high_priority, pos, stage),
                    key,
                ));
            }
        }

        queue.len()
    }

    /// Makes `dependency_task` wait for `chunk_pos` to reach `req_stage`.
    ///
    /// The holder records this requirement separately from its ticket level.
    /// The returned flags identify newly created stages whose own neighbors
    /// still need to be added to the graph.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ensure_dependency_chain(
        graph: &mut DAG,
        queue: &mut BinaryHeap<TaskHeapNode>,
        last_level: &ChunkLevel,
        last_high_priority: &[ChunkPos],
        dependency_task: NodeKey,
        chunk_pos: ChunkPos,
        holder: &mut ChunkHolder,
        req_stage: StagedChunkEnum,
    ) -> [bool; StagedChunkEnum::COUNT] {
        // Insert occupied_by edge head
        holder.occupied_by = graph.edges.insert(crate::chunk_system::dag::Edge::new(
            dependency_task,
            holder.occupied_by,
        ));

        if !holder.occupied.is_null() {
            graph.add_edge(holder.occupied, dependency_task);
        }

        // Only a ticket change can change target_stage. The next level
        // update checks it against the previous ticket level.
        if holder.dependency_stage < req_stage {
            holder.dependency_stage = req_stage;
        }

        // Effective target is the max of what the player wants and what dependencies need.
        let effective_target = holder.target_stage.max(holder.dependency_stage);
        let mut newly_created = [false; StagedChunkEnum::COUNT];

        // Create any missing tasks from current_stage+1 up to effective_target.
        // We do this even when current_stage >= req_stage, because dependency_stage may
        // require tasks beyond req_stage that haven't been created yet.
        if holder.current_stage < effective_target {
            let empty = StagedChunkEnum::Empty as usize;
            let start = (holder.current_stage as usize + 1).max(empty);
            let end = effective_target as u8 as usize;

            for (i, flag) in newly_created[start..=end].iter_mut().enumerate() {
                let stage_i = start + i;
                if holder.tasks[stage_i].is_null() {
                    let new_node = graph
                        .nodes
                        .insert(Node::new(chunk_pos, StagedChunkEnum::from(stage_i as u8)));
                    holder.tasks[stage_i] = new_node;
                    *flag = true;
                    if !holder.occupied.is_null() {
                        graph.add_edge(holder.occupied, new_node);
                    }
                }
            }

            for stage_i in start..=end {
                if !newly_created[stage_i] {
                    continue;
                }
                let cur = holder.tasks[stage_i];

                if stage_i > empty {
                    let prev = holder.tasks[stage_i - 1];
                    if !prev.is_null() {
                        graph.add_edge(prev, cur);
                    }
                }
                if stage_i < end {
                    let next = holder.tasks[stage_i + 1];
                    if !next.is_null() && !newly_created[stage_i + 1] {
                        graph.add_edge(cur, next);
                    }
                }
            }

            // Queue the entry task (lowest unblocked stage)
            let entry_task = holder.tasks[start];
            if !entry_task.is_null()
                && let Some(n) = graph.nodes.get_mut(entry_task)
                && n.in_degree == 0
                && !n.in_queue
            {
                n.in_queue = true;
                queue.push(TaskHeapNode(
                    Self::calc_priority(
                        last_level,
                        last_high_priority,
                        chunk_pos,
                        StagedChunkEnum::from(start as u8),
                    ),
                    entry_task,
                ));
            }
        }

        // Completed stages have no node left to wait on. A worker holding
        // this chunk is already accounted for by the occupied edge above.
        if holder.current_stage >= req_stage {
            return newly_created;
        }

        let req_end = req_stage as u8 as usize;
        let ano_task = holder.tasks[req_end];
        debug_assert!(
            !ano_task.is_null(),
            "holder.tasks[req_stage] must not be null before adding edge"
        );
        graph.add_edge(ano_task, dependency_task);

        newly_created
    }

    fn first_missing_chunk(&self, pos: ChunkPos, stage: StagedChunkEnum) -> Option<ChunkPos> {
        let read_radius = stage.get_read_radius();
        for dx in -read_radius..=read_radius {
            for dy in -read_radius..=read_radius {
                let neighbor = pos.add_raw(dx, dy);
                if self
                    .chunk_map
                    .get(&neighbor)
                    .is_none_or(|h| h.chunk.is_none())
                {
                    return Some(neighbor);
                }
            }
        }
        None
    }

    fn park_waiting_task(&mut self, node_key: NodeKey, missing: ChunkPos) {
        if self.waiting_for_chunks.insert(node_key) {
            self.waiters_by_pos
                .entry(missing)
                .or_default()
                .push(node_key);
        }
    }

    fn wake_waiting_at(&mut self, pos: ChunkPos) {
        let Some(waiters) = self.waiters_by_pos.remove(&pos) else {
            return;
        };
        let mut now_ready: Vec<NodeKey> = Vec::new();
        let mut stale: Vec<NodeKey> = Vec::new();

        for node_key in waiters {
            if !self.waiting_for_chunks.contains(&node_key) {
                continue;
            }
            let Some(node) = self.graph.nodes.get(node_key) else {
                self.waiting_for_chunks.remove(&node_key);
                continue;
            };
            let Some(holder) = self.chunk_map.get(&node.pos) else {
                self.waiting_for_chunks.remove(&node_key);
                stale.push(node_key);
                continue;
            };
            let effective_target = holder.target_stage.max(holder.dependency_stage);
            if holder.current_stage >= node.stage
                || holder.tasks[node.stage as usize] != node_key
                || node.stage > effective_target
            {
                self.waiting_for_chunks.remove(&node_key);
                stale.push(node_key);
                continue;
            }
            if let Some(next_missing) = self.first_missing_chunk(node.pos, node.stage) {
                self.waiters_by_pos
                    .entry(next_missing)
                    .or_default()
                    .push(node_key);
            } else {
                // All neighbor chunk data is present; even if `in_degree > 0`, the task is now
                // waiting on its DAG dependency rather than missing chunks.
                self.waiting_for_chunks.remove(&node_key);
                if node.in_degree == 0 {
                    now_ready.push(node_key);
                }
            }
        }

        for node_key in stale {
            self.drop_node(node_key);
        }
        for node_key in now_ready {
            if let Some(n) = self.graph.nodes.get_mut(node_key)
                && n.in_degree == 0
                && !n.in_queue
            {
                n.in_queue = true;
                let priority =
                    Self::calc_priority(&self.last_level, &self.last_high_priority, n.pos, n.stage);
                self.queue.push(TaskHeapNode(priority, node_key));
            }
        }
    }

    /// Full sweep over `waiting_for_chunks`, run during periodic GC and idle recovery.
    fn check_waiting_tasks(&mut self) {
        if self.waiting_for_chunks.is_empty() {
            self.waiters_by_pos.clear();
            return;
        }

        let mut now_ready: Vec<NodeKey> = Vec::new();
        let mut stale: Vec<NodeKey> = Vec::new();
        self.waiters_by_pos.clear();

        let waiting_keys: Vec<NodeKey> = self.waiting_for_chunks.iter().copied().collect();
        for node_key in waiting_keys {
            let Some(node) = self.graph.nodes.get(node_key) else {
                self.waiting_for_chunks.remove(&node_key);
                continue;
            };

            let Some(holder) = self.chunk_map.get(&node.pos) else {
                self.waiting_for_chunks.remove(&node_key);
                stale.push(node_key);
                continue;
            };

            let effective_target = holder.target_stage.max(holder.dependency_stage);
            if holder.current_stage >= node.stage
                || holder.tasks[node.stage as usize] != node_key
                || node.stage > effective_target
            {
                self.waiting_for_chunks.remove(&node_key);
                stale.push(node_key);
                continue;
            }

            if let Some(missing) = self.first_missing_chunk(node.pos, node.stage) {
                self.waiters_by_pos
                    .entry(missing)
                    .or_default()
                    .push(node_key);
            } else {
                self.waiting_for_chunks.remove(&node_key);
                if node.in_degree == 0 {
                    now_ready.push(node_key);
                }
            }
        }

        for node_key in stale {
            self.drop_node(node_key);
        }

        for node_key in now_ready {
            if let Some(n) = self.graph.nodes.get_mut(node_key)
                && n.in_degree == 0
                && !n.in_queue
            {
                n.in_queue = true;
                let priority =
                    Self::calc_priority(&self.last_level, &self.last_high_priority, n.pos, n.stage);
                self.queue.push(TaskHeapNode(priority, node_key));
            }
        }
    }

    #[expect(clippy::too_many_lines)]
    fn resort_work(
        &mut self,
        level: &Level,
        new_data: (Option<LevelChange>, Option<Vec<ChunkPos>>),
    ) -> bool {
        if new_data.0.is_none() && new_data.1.is_none() {
            return false;
        }
        if let Some(high_priority) = new_data.1 {
            self.last_high_priority = high_priority;
            self.queue_dirty = true;
            self.high_priority_dirty = true;
            // A new force ticket may be the first request after a plugin registered
            // its biome. The required generation stage can stay unchanged.
            if !self.blocked_stages.is_empty() && self.listener.has_pending_requests() {
                self.retry_blocked_stages(level);
            }
        }
        let Some(new_level) = new_data.0 else {
            return false;
        };
        for (pos, level) in new_level.1 {
            if level >= ChunkLoading::MAX_LEVEL {
                self.last_level.remove(&pos);
            } else {
                self.last_level.insert(pos, level);
            }
        }
        let mut worklist: std::collections::VecDeque<(ChunkPos, StagedChunkEnum, NodeKey)> =
            std::collections::VecDeque::new();

        for (pos, (old_stage, new_stage)) in new_level.0 {
            debug_assert_ne!(old_stage, new_stage);
            debug_assert_eq!(
                new_stage,
                StagedChunkEnum::level_to_stage(
                    *self
                        .last_level
                        .get(&pos)
                        .unwrap_or(&ChunkLoading::MAX_LEVEL)
                )
            );
            let mut holder = self.chunk_map.remove(&pos).unwrap_or_default();
            debug_assert_eq!(holder.target_stage, old_stage);
            if new_stage < old_stage {
                self.dependency_gc_pending = true;
            }
            holder.target_stage = new_stage;
            if holder.refused {
                if new_stage == StagedChunkEnum::None {
                    if holder.dependency_stage != StagedChunkEnum::None {
                        let has_valid_task = self.graph.prune_edge_chain(&mut holder.occupied_by);
                        if !has_valid_task {
                            holder.dependency_stage = StagedChunkEnum::None;
                        }
                    }
                    if holder.dependency_stage != StagedChunkEnum::None {
                        self.chunk_map.insert(pos, holder);
                    }
                } else {
                    self.listener
                        .fail_single_chunk_listeners(pos, "Chunk has an unsupported DataVersion");
                    self.chunk_map.insert(pos, holder);
                }
                continue;
            }

            // Effective target is what we actually need to schedule tasks up to.
            let effective_old = old_stage.max(holder.dependency_stage);
            let effective_new = new_stage.max(holder.dependency_stage);

            if effective_old > effective_new {
                for i in (effective_new.max(holder.current_stage) as usize + 1)
                    ..=(effective_old as usize)
                {
                    let task = &mut holder.tasks[i];
                    if !task.is_null() {
                        let is_in_flight = self.graph.nodes.get(*task).is_some_and(|n| n.in_flight);
                        if !is_in_flight {
                            self.waiting_for_chunks.remove(task);
                            self.drop_node(*task);
                            *task = NodeKey::null();
                        }
                    }
                }
                if new_stage == StagedChunkEnum::None {
                    if holder.dependency_stage != StagedChunkEnum::None {
                        let has_valid_task = self.graph.prune_edge_chain(&mut holder.occupied_by);
                        if !has_valid_task {
                            holder.dependency_stage = StagedChunkEnum::None;
                        }
                    }
                    if holder.dependency_stage == StagedChunkEnum::None {
                        self.unload_chunks.insert(pos);
                    }
                }
            } else {
                if old_stage == StagedChunkEnum::None {
                    self.unload_chunks.remove(&pos);
                    if holder.current_stage == StagedChunkEnum::Full && !holder.public {
                        holder.public = true;
                        match holder.chunk.as_ref().expect("chunk exists") {
                            Chunk::Level(chunk) => {
                                self.apply_lighting_override(chunk);
                                self.publish_chunk(pos, chunk);
                                self.listener.process_new_chunk(pos, chunk);
                            }
                            Chunk::Proto(_) => panic!(),
                        }
                    }
                }
                for i in (effective_old.max(holder.current_stage) as u8 + 1)..=(effective_new as u8)
                {
                    let task = &mut holder.tasks[i as usize];
                    if task.is_null() {
                        *task = self.graph.nodes.insert(Node::new(pos, i.into()));
                        if !holder.occupied.is_null() {
                            self.graph.add_edge(holder.occupied, *task);
                        }
                    }
                    let task = *task;
                    if i > 1 {
                        let stage = StagedChunkEnum::from(i);
                        let dependency = stage.get_direct_dependencies();
                        let radius = stage.get_direct_radius();
                        self.unload_chunks.remove(&pos);
                        let req_stage = dependency[0];
                        let newly_created = Self::ensure_dependency_chain(
                            &mut self.graph,
                            &mut self.queue,
                            &self.last_level,
                            &self.last_high_priority,
                            task,
                            pos,
                            &mut holder,
                            req_stage,
                        );
                        for (stage_i, &created) in newly_created.iter().enumerate() {
                            if created && stage_i > 1 {
                                let stage = StagedChunkEnum::from(stage_i as u8);
                                let dependency = stage.get_direct_dependencies();
                                let radius = stage.get_direct_radius();
                                let cur_task = holder.tasks[stage_i];
                                for r in 1..=(radius as u8) {
                                    let neighbor_req = dependency[r as usize];
                                    for &(ndx, ndz) in
                                        pumpkin_data::chunk_view_lut::get_chebyshev_ring(r)
                                    {
                                        let neighbor_pos = pos.add_raw(ndx as i32, ndz as i32);
                                        worklist.push_back((neighbor_pos, neighbor_req, cur_task));
                                    }
                                }
                            }
                        }

                        for r in 1..=(radius as u8) {
                            let req_stage = dependency[r as usize];
                            for &(dx, dz) in pumpkin_data::chunk_view_lut::get_chebyshev_ring(r) {
                                let new_pos = pos.add_raw(dx as i32, dz as i32);
                                self.unload_chunks.remove(&new_pos);
                                worklist.push_back((new_pos, req_stage, task));
                            }
                        }
                    }
                    let node = self.graph.nodes.get_mut(task).expect("node exists");
                    if node.in_degree == 0 && !node.in_queue {
                        node.in_queue = true;
                        self.queue.push(TaskHeapNode(
                            Self::calc_priority(
                                &self.last_level,
                                &self.last_high_priority,
                                pos,
                                node.stage,
                            ),
                            task,
                        ));
                    }
                }
            }
            self.chunk_map.insert(pos, holder);
        }

        while let Some((pos, req_stage, dep_task)) = worklist.pop_front() {
            self.unload_chunks.remove(&pos);
            let mut holder = self.chunk_map.remove(&pos).unwrap_or_default();
            let newly_created = Self::ensure_dependency_chain(
                &mut self.graph,
                &mut self.queue,
                &self.last_level,
                &self.last_high_priority,
                dep_task,
                pos,
                &mut holder,
                req_stage,
            );
            for (stage_i, &created) in newly_created.iter().enumerate() {
                if created && stage_i > 1 {
                    let stage = StagedChunkEnum::from(stage_i as u8);
                    let dependency = stage.get_direct_dependencies();
                    let radius = stage.get_direct_radius();
                    let cur_task = holder.tasks[stage_i];
                    for r in 1..=(radius as u8) {
                        let neighbor_req = dependency[r as usize];
                        for &(dx, dz) in pumpkin_data::chunk_view_lut::get_chebyshev_ring(r) {
                            let neighbor_pos = pos.add_raw(dx as i32, dz as i32);
                            worklist.push_back((neighbor_pos, neighbor_req, cur_task));
                        }
                    }
                }
            }
            self.chunk_map.insert(pos, holder);
        }

        self.queue_dirty = true;
        true
    }

    fn add_neighbors(
        worklist: &mut Vec<(ChunkPos, StagedChunkEnum)>,
        pos: ChunkPos,
        stage: StagedChunkEnum,
    ) {
        let radius = stage.get_direct_radius();
        if radius == 0 {
            return;
        }
        let dependencies = stage.get_direct_dependencies();
        for r in 1..=(radius as u8) {
            let req = dependencies[r as usize];
            for &(dx, dz) in pumpkin_data::chunk_view_lut::get_chebyshev_ring(r) {
                let neighbor = pos.add_raw(dx as i32, dz as i32);
                worklist.push((neighbor, req));
            }
        }
    }

    fn recompute_dependency_stages(&mut self) {
        let mut required: HashMapType<ChunkPos, StagedChunkEnum> = HashMapType::default();
        let mut worklist: Vec<(ChunkPos, StagedChunkEnum)> = self
            .chunk_map
            .iter()
            .filter(|(_, holder)| holder.target_stage != StagedChunkEnum::None)
            .map(|(pos, holder)| (*pos, holder.target_stage))
            .collect();

        while let Some((pos, req)) = worklist.pop() {
            let entry = required.entry(pos).or_insert(StagedChunkEnum::None);
            if *entry >= req {
                continue;
            }
            let start = *entry as u8 + 1;
            *entry = req;

            // Only expand the stages that were not already accounted for.
            for i in start..=(req as u8) {
                let stage = StagedChunkEnum::from(i);
                Self::add_neighbors(&mut worklist, pos, stage);
            }
        }

        let mut nodes_to_drop = Vec::new();
        let mut newly_unused = Vec::new();
        for (pos, holder) in &mut self.chunk_map {
            let new_dependency = required.get(pos).copied().unwrap_or(StagedChunkEnum::None);
            if new_dependency >= holder.dependency_stage {
                continue;
            }
            holder.dependency_stage = new_dependency;

            let effective_target = holder.target_stage.max(new_dependency);
            for (i, &task) in holder
                .tasks
                .iter()
                .enumerate()
                .skip(effective_target as usize + 1)
            {
                if !task.is_null() {
                    nodes_to_drop.push((*pos, i, task));
                }
            }
            if effective_target == StagedChunkEnum::None {
                newly_unused.push(*pos);
            }
        }
        self.unload_chunks.extend(newly_unused);

        for (pos, index, task) in nodes_to_drop {
            if self
                .graph
                .nodes
                .get(task)
                .is_some_and(|node| node.in_flight)
            {
                continue;
            }
            self.waiting_for_chunks.remove(&task);
            self.drop_node(task);
            if let Some(holder) = self.chunk_map.get_mut(&pos) {
                holder.tasks[index] = NodeKey::null();
            }
        }

        if !self.queue_dirty {
            self.purge_dropped_queue_entries();
        }
    }

    /// Drop heap entries whose node has been cancelled. They are skipped when popped,
    /// but a saturated queue is never drained, so without this the heap keeps every
    /// cancelled task of every chunk the player has flown past and `sort_queue` gets
    /// slower on each level change.
    fn purge_dropped_queue_entries(&mut self) {
        if self.queue.is_empty() {
            return;
        }
        let graph = &self.graph;
        let tasks: Vec<_> = self
            .queue
            .drain()
            .filter(|task| graph.nodes.contains_key(task.1))
            .collect();
        self.queue = BinaryHeap::from(tasks);
    }

    fn garbage_collect_dependencies(&mut self) {
        self.dependency_gc_pending = false;
        self.last_dependency_gc = Instant::now();
        self.recompute_dependency_stages();

        // Garbage collect stranded dependencies and empty holders
        let mut stranded = Vec::new();
        let mut empty_holders = Vec::new();

        for (pos, holder) in &self.chunk_map {
            if holder.target_stage == StagedChunkEnum::None {
                if holder.dependency_stage != StagedChunkEnum::None {
                    stranded.push(*pos);
                } else if holder.current_stage == StagedChunkEnum::None
                    && holder.chunk.is_none()
                    && holder.occupied.is_null()
                    && holder.tasks.iter().all(Key::is_null)
                    && !holder.public
                {
                    empty_holders.push(*pos);
                }
            }
        }

        for pos in stranded {
            let holder = self.chunk_map.get_mut(&pos).expect("holder exists");
            if !holder.occupied.is_null() && self.graph.nodes.contains_key(holder.occupied) {
                continue;
            }

            let has_valid_task = self.graph.prune_edge_chain(&mut holder.occupied_by);
            if !has_valid_task {
                holder.dependency_stage = StagedChunkEnum::None;
                self.unload_chunks.insert(pos);
            }
        }

        for pos in empty_holders {
            if let Some(mut holder) = self.chunk_map.remove(&pos) {
                self.graph.drop_edge_chain(holder.occupied_by);
                holder.occupied_by = EdgeKey::null();
            }
        }
    }

    fn drop_unloaded_tasks(&mut self, holder: &mut ChunkHolder) {
        for task in holder.tasks {
            if !task.is_null() {
                let is_in_flight = self.graph.nodes.get(task).is_some_and(|n| n.in_flight);
                if !is_in_flight {
                    self.waiting_for_chunks.remove(&task);
                    self.drop_node(task);
                }
            }
        }

        self.graph.drop_edge_chain(holder.occupied_by);
        holder.occupied_by = EdgeKey::null();
    }

    fn process_unload_queue(&mut self, level: &Level) {
        if self.unload_chunks.is_empty() {
            return;
        }

        let hook = level.chunk_save_hook();

        let mut unload_chunks = HashSetType::default();
        swap(&mut unload_chunks, &mut self.unload_chunks);
        let mut chunks = Vec::with_capacity(unload_chunks.len());
        let mut clean = Vec::new();
        for pos in unload_chunks {
            let Some(mut holder) = self.chunk_map.remove(&pos) else {
                continue;
            };
            if holder.target_stage != StagedChunkEnum::None
                || holder.dependency_stage != StagedChunkEnum::None
            {
                self.chunk_map.insert(pos, holder);
                continue;
            }
            if !holder.occupied.is_null() {
                self.chunk_map.insert(pos, holder);
                self.unload_chunks.insert(pos);
                continue;
            }

            // Keep the reservation check and unpublication atomic without
            // changing the order of task cleanup and the unload notification.
            let finishing = holder.public.then(|| level.unload_gate());
            if finishing.as_ref().is_some_and(|gate| gate.defers(pos)) {
                self.chunk_map.insert(pos, holder);
                self.unload_chunks.insert(pos);
                continue;
            }

            self.drop_unloaded_tasks(&mut holder);

            // Register the write before the chunk disappears from snapshots.
            if holder.chunk.is_some() {
                let mut pending = self
                    .io_lock
                    .0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *pending.entry(pos).or_default() += 1;
            }
            if holder.public {
                self.unpublish_chunk(pos, || level.is_chunk_watched(&pos));
                holder.public = false;
            }
            drop(finishing);

            if let Some(mut chunk) = holder.chunk {
                let dirty = match &chunk {
                    Chunk::Level(chunk) => {
                        if let Some(hook) = hook.as_ref() {
                            hook.before_chunk_save(chunk, true);
                        }
                        chunk.is_dirty()
                    }
                    Chunk::Proto(proto) => {
                        !matches!(proto.stage, StagedChunkEnum::Empty | StagedChunkEnum::None)
                    }
                };
                if dirty {
                    if let Chunk::Proto(proto) = &mut chunk {
                        proto.unload_generator = holder.generator;
                    }
                    chunks.push((pos, chunk));
                } else {
                    clean.push(pos);
                }
            }
        }
        if !clean.is_empty() {
            super::worker_logic::release_chunk_writes(&self.io_lock, clean);
        }
        if chunks.is_empty() {
            return;
        }
        if let Err(e) = self
            .io_write
            .blocking_send(ChunkWrite::save(&self.io_lock, chunks))
        {
            error!(
                "Failed to send chunks to io write thread during save (may have shut down): {:?}",
                e
            );
        }
    }

    fn save_all_chunk(&mut self, save_proto_chunk: bool, level: &Level) {
        let mut chunks = Vec::with_capacity(self.chunk_map.len());
        let hook = level.chunk_save_hook();

        for (pos, holder) in &mut self.chunk_map {
            if let Some(chunk) = &holder.chunk {
                if let Chunk::Level(sync_chunk) = chunk
                    && let Some(hook) = hook.as_ref()
                {
                    hook.before_chunk_save(sync_chunk, false);
                }
                let should_save = match chunk {
                    Chunk::Level(sync_chunk) => sync_chunk.is_dirty(),
                    Chunk::Proto(proto) => {
                        save_proto_chunk
                            && !matches!(
                                proto.stage,
                                crate::chunk_system::chunk_state::StagedChunkEnum::Empty
                                    | crate::chunk_system::chunk_state::StagedChunkEnum::None
                            )
                    }
                };

                if should_save {
                    let chunk_to_save = match chunk {
                        Chunk::Level(sync_chunk) => Chunk::Level(sync_chunk.clone()),
                        Chunk::Proto(_) => holder.chunk.take().expect("proto chunk exists"),
                    };
                    chunks.push((*pos, chunk_to_save));
                }
            }
        }

        if chunks.is_empty() {
            return;
        }

        info!(
            "Saving {} chunks (collected from {} holders)...",
            chunks.len(),
            self.chunk_map.len()
        );

        let mut data = self
            .io_lock
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (pos, _) in &chunks {
            *data.entry(*pos).or_insert(0) += 1;
        }
        drop(data);

        if let Err(e) = self
            .io_write
            .blocking_send(ChunkWrite::save(&self.io_lock, chunks))
        {
            error!("Failed to send chunks to io write thread: {:?}", e);
        }
    }

    fn park_stage(
        &mut self,
        pos: ChunkPos,
        stage: StagedChunkEnum,
        reason: BlockedStage,
        chunk: Option<Chunk>,
    ) {
        if let Some(holder) = self.chunk_map.get_mut(&pos) {
            holder.chunk = chunk;
            let task = holder.tasks[stage as usize];
            if let Some(node) = self.graph.nodes.get_mut(task) {
                node.in_flight = false;
                self.blocked_stages.insert(task, reason);
            }
            let occupied = std::mem::replace(&mut holder.occupied, NodeKey::null());
            self.drop_node(occupied);
        }
    }

    fn retry_blocked_stages(&mut self, level: &Level) {
        self.blocked_stages.retain(|&task, reason| {
            let Some(node) = self.graph.nodes.get_mut(task) else {
                return false;
            };
            let blocked = match reason {
                BlockedStage::CallbackUnavailable(since) => {
                    since.elapsed() < Duration::from_secs(1)
                }
                BlockedStage::MissingBiome(name) => crate::biome::custom::id(name).is_none(),
                BlockedStage::FailedNoise(generator) => {
                    let current = level.world_gen_snapshot();
                    if std::ptr::eq(generator.as_ptr(), Arc::as_ptr(&current.generator)) {
                        return true;
                    }
                    // Retry from the last good stage. Keeping the original snapshot
                    // here would send the same chunk back to the failed generator.
                    if let Some(holder) = self.chunk_map.get_mut(&node.pos) {
                        holder.generator = Some(current);
                    }
                    false
                }
            };
            if blocked {
                return true;
            }
            if node.in_degree == 0 && !node.in_queue {
                node.in_queue = true;
                self.queue.push(TaskHeapNode(
                    Self::calc_priority(
                        &self.last_level,
                        &self.last_high_priority,
                        node.pos,
                        node.stage,
                    ),
                    task,
                ));
            }
            false
        });

        self.cancel_blocked_requests();
    }

    fn cancel_blocked_requests(&self) {
        if self.blocked_stages.is_empty() || !self.listener.has_pending_requests() {
            return;
        }
        // Release requests for blocked chunks and their dependants without generating replacements.
        let mut pending: Vec<_> = self.blocked_stages.keys().copied().collect();
        let mut seen = HashSetType::default();
        let mut blocked = HashSetType::default();
        while let Some(task) = pending.pop() {
            let Some(node) = self.graph.nodes.get(task) else {
                continue;
            };
            if !seen.insert(task) {
                continue;
            }
            blocked.insert(node.pos);
            let mut edge = node.edge;
            while let Some(next) = self.graph.edges.get(edge) {
                pending.push(next.to);
                edge = next.next;
            }
        }
        self.listener.cancel_blocked(&blocked);
    }

    fn drop_node(&mut self, node: NodeKey) {
        self.blocked_stages.remove(&node);
        let Some(old) = self.graph.nodes.remove(node) else {
            return;
        };
        let mut edge = old.edge;
        while !edge.is_null() {
            let cur = self.graph.edges.remove(edge).expect("edge exists");
            if let Some(node) = self.graph.nodes.get_mut(cur.to) {
                debug_assert!(node.in_degree >= 1);
                node.in_degree -= 1;
                if node.in_degree == 0
                    && !node.in_queue
                    && !self.blocked_stages.contains_key(&cur.to)
                {
                    self.waiting_for_chunks.remove(&cur.to);
                    self.queue.push(TaskHeapNode(
                        Self::calc_priority(
                            &self.last_level,
                            &self.last_high_priority,
                            node.pos,
                            node.stage,
                        ),
                        cur.to,
                    ));
                    node.in_queue = true;
                }
            }
            edge = cur.next;
        }
    }

    fn drop_satisfied_tasks(&mut self, holder: &mut ChunkHolder, stage: StagedChunkEnum) {
        // A neighboring generation cache may already have advanced this holder past the
        // returning task's stage. Drop every scheduled task satisfied by the returned data
        // from highest stage to lowest so internal edges do not enqueue stale intermediate
        // tasks that are immediately dropped.
        for task in holder.tasks[(StagedChunkEnum::None as usize + 1)..=(stage as usize)]
            .iter_mut()
            .rev()
        {
            if !task.is_null() {
                self.waiting_for_chunks.remove(task);
                self.drop_node(*task);
                *task = NodeKey::null();
            }
        }
    }

    #[expect(clippy::too_many_lines)]
    fn receive_chunk(&mut self, pos: ChunkPos, data: RecvChunk) {
        match data {
            RecvChunk::IO { chunk, generator } => {
                let mut holder = self.chunk_map.remove(&pos).expect("holder exists");
                holder.generator = matches!(chunk, Chunk::Proto(_)).then_some(generator);
                if holder.chunk.is_some() {
                    warn!(
                        "receive_chunk(IO): holder already has chunk at {:?}; replacing",
                        pos
                    );
                }
                debug_assert_eq!(holder.current_stage, StagedChunkEnum::None);

                let stage = StagedChunkEnum::from(chunk.get_stage_id());
                self.drop_satisfied_tasks(&mut holder, stage);
                holder.current_stage = stage;
                debug_assert!(self.graph.nodes.contains_key(holder.occupied));
                self.drop_node(holder.occupied);
                holder.occupied = NodeKey::null();

                match &chunk {
                    Chunk::Level(data) if !self.closing => {
                        self.apply_lighting_override(data);
                        let result = self.publish_chunk(pos, data);
                        if result.is_some() {
                            warn!(
                                "receive_chunk(IO): replacing existing public chunk at {:?}",
                                pos
                            );
                        }
                        holder.public = true;
                        trace!(
                            "Notifying players: chunk {:?} loaded from disk (Full status)",
                            pos
                        );
                        self.listener.process_new_chunk(pos, data);
                    }
                    Chunk::Level(_) => {}
                    Chunk::Proto(_) => {
                        if holder.public {
                            debug!(
                                "Chunk {:?} downgraded to Proto for relighting, marking as non-public",
                                pos
                            );
                            self.unpublish_chunk(pos, || true);
                            holder.public = false;
                        }
                    }
                }
                holder.chunk = Some(chunk);
                self.chunk_map.insert(pos, holder);

                // A new chunk arrived — unblock tasks waiting on this chunk.
                self.wake_waiting_at(pos);
            }
            RecvChunk::MissingCustomBiome(name) => {
                warn!("Chunk {pos:?} is waiting for custom biome {name}");
                // A direct fetch holds a force ticket until its listener returns.
                // Release it now, even if no further generation work is ready.
                self.listener
                    .fail_single_chunk_listeners(pos, &format!("Missing custom biome {name}"));
                self.park_stage(
                    pos,
                    StagedChunkEnum::Empty,
                    BlockedStage::MissingBiome(name),
                    None,
                );
            }
            RecvChunk::CallbackUnavailable(cache, stage) => {
                // The stage never ran. Restore its entire write area before retrying.
                self.running_gen_count -= 1;
                let mut center = None;
                let mut restored_positions = Vec::with_capacity(cache.chunks.len());
                for (index, chunk) in (0..).zip(cache.chunks) {
                    let x = cache.x + index / cache.size;
                    let z = cache.z + index % cache.size;
                    let neighbor = ChunkPos::new(x, z);
                    if neighbor == pos {
                        center = Some(chunk);
                        continue;
                    }
                    let holder = self.chunk_map.get_mut(&neighbor).expect("holder exists");
                    holder.chunk = Some(chunk);
                    holder.occupied = NodeKey::null();
                    restored_positions.push(neighbor);
                }
                self.park_stage(
                    pos,
                    stage,
                    BlockedStage::CallbackUnavailable(Instant::now()),
                    center,
                );
                self.cancel_blocked_requests();
                self.wake_waiting_at(pos);
                for neighbor in restored_positions {
                    self.wake_waiting_at(neighbor);
                }
            }
            RecvChunk::NoiseFailed(mut cache, generator) => {
                // Noise owns only the center. Retrying a fuel-exhausted worker immediately
                // would keep the scheduler busy and never release dependent requests.
                self.running_gen_count -= 1;
                warn!("Custom noise failed without a fallback at {pos:?}");
                let chunk = cache.chunks.pop();
                let reached = chunk
                    .as_ref()
                    .map(|c| StagedChunkEnum::from(c.get_stage_id()));
                self.park_stage(
                    pos,
                    StagedChunkEnum::Noise,
                    BlockedStage::FailedNoise(generator),
                    chunk,
                );
                if let Some(reached) = reached
                    && let Some(mut holder) = self.chunk_map.remove(&pos)
                {
                    if reached > holder.current_stage {
                        self.drop_satisfied_tasks(&mut holder, reached);
                        holder.current_stage = reached;
                    }
                    self.chunk_map.insert(pos, holder);
                }
                self.wake_waiting_at(pos);
            }
            RecvChunk::Generation(data, generator) => {
                let mut generator = Some(generator);
                let mut dx = 0;
                let mut dy = 0;
                for chunk in data.chunks {
                    let new_pos = ChunkPos::new(data.x + dx, data.z + dy);
                    match chunk {
                        Chunk::Level(chunk) => {
                            let mut holder =
                                self.chunk_map.remove(&new_pos).expect("holder exists");
                            let stage = StagedChunkEnum::Full;
                            holder.generator = None;
                            if new_pos == pos {
                                if holder.current_stage != StagedChunkEnum::Spawn {
                                    warn!(
                                        "receive_chunk(Level): holder at {:?} for pos {:?} expected {:?}; aligning",
                                        holder.current_stage,
                                        new_pos,
                                        StagedChunkEnum::Spawn
                                    );
                                    holder.current_stage = StagedChunkEnum::Spawn;
                                }
                                self.drop_satisfied_tasks(&mut holder, stage);
                                if self.graph.nodes.contains_key(holder.occupied) {
                                    self.drop_node(holder.occupied);
                                }
                                holder.current_stage = stage;

                                if self.closing {
                                    holder.chunk = Some(Chunk::Level(chunk));
                                } else {
                                    let was_public = holder.public;
                                    self.apply_lighting_override(&chunk);
                                    let public_chunk = chunk.clone();
                                    if was_public {
                                        self.publish_chunk(new_pos, &public_chunk);
                                        info!(
                                            "Notifying players: regenerated chunk at {:?} (was already public)",
                                            new_pos
                                        );
                                        self.listener.process_new_chunk(new_pos, &chunk);
                                        holder.chunk = Some(Chunk::Level(chunk));
                                    } else {
                                        holder.chunk = Some(Chunk::Level(chunk));
                                        let result = self.publish_chunk(new_pos, &public_chunk);
                                        holder.public = true;
                                        if result.is_some() {
                                            warn!(
                                                "public_chunk_map.insert returned existing chunk for {new_pos:?}"
                                            );
                                        }
                                        // Listener registration checks the loaded map. Release
                                        // its shard lock before taking the listener lock.
                                        self.listener.process_new_chunk(new_pos, &public_chunk);
                                    }
                                }
                            } else {
                                self.drop_satisfied_tasks(&mut holder, stage);
                                holder.current_stage = stage;
                                holder.chunk = Some(Chunk::Level(chunk));
                            }

                            if !holder.occupied.is_null()
                                && self.graph.nodes.contains_key(holder.occupied)
                            {
                                self.drop_node(holder.occupied);
                            }
                            holder.occupied = NodeKey::null();

                            self.chunk_map.insert(new_pos, holder);
                        }
                        Chunk::Proto(chunk) => {
                            let mut holder =
                                self.chunk_map.remove(&new_pos).expect("holder exists");

                            let stage = StagedChunkEnum::from(chunk.stage_id());
                            self.drop_satisfied_tasks(&mut holder, stage);

                            if new_pos == pos {
                                // Neighbors in the write area keep their own snapshots.
                                holder.generator = generator.take();
                                debug_assert_ne!(holder.current_stage, StagedChunkEnum::None);
                                if self.graph.nodes.contains_key(holder.occupied) {
                                    self.drop_node(holder.occupied);
                                }
                                holder.current_stage = stage;
                            } else {
                                if holder.current_stage < stage {
                                    holder.current_stage = stage;
                                }
                                if !holder.occupied.is_null()
                                    && self.graph.nodes.contains_key(holder.occupied)
                                {
                                    self.drop_node(holder.occupied);
                                }
                            }

                            holder.occupied = NodeKey::null();
                            holder.chunk = Some(Chunk::Proto(chunk));
                            self.chunk_map.insert(new_pos, holder);
                        }
                    }
                    dy += 1;
                    if dy == data.size {
                        dy = 0;
                        dx += 1;
                    }
                }
                for wx in 0..data.size {
                    for wz in 0..data.size {
                        self.wake_waiting_at(ChunkPos::new(data.x + wx, data.z + wz));
                    }
                }

                self.running_gen_count -= 1;
            }
            RecvChunk::GenerationFailure {
                pos: fail_pos,
                stage,
                error,
            } => {
                if stage != StagedChunkEnum::Empty {
                    self.running_gen_count -= 1;
                }
                error!(
                    "Received generation failure notification for chunk {:?} at stage {:?}: {}",
                    fail_pos, stage, error
                );

                if let Some(mut holder) = self.chunk_map.remove(&pos) {
                    let target_stage = holder.target_stage;

                    if !holder.occupied.is_null() {
                        if self.graph.nodes.contains_key(holder.occupied) {
                            self.drop_node(holder.occupied);
                        }
                        holder.occupied = NodeKey::null();
                    }

                    for i in 0..holder.tasks.len() {
                        if !holder.tasks[i].is_null() {
                            self.waiting_for_chunks.remove(&holder.tasks[i]);
                            self.drop_node(holder.tasks[i]);
                            holder.tasks[i] = NodeKey::null();
                        }
                    }

                    holder.current_stage = StagedChunkEnum::None;
                    holder.generator = None;
                    holder.dependency_stage = StagedChunkEnum::None;
                    holder.chunk = None;

                    for i in (StagedChunkEnum::None as usize + 1)..=(target_stage as usize) {
                        let stage_enum = StagedChunkEnum::from(i as u8);
                        let task_node = Node::new(pos, stage_enum);
                        holder.tasks[i] = self.graph.nodes.insert(task_node);

                        if i > (StagedChunkEnum::None as usize + 1) {
                            self.graph.add_edge(holder.tasks[i - 1], holder.tasks[i]);
                        }
                    }

                    if target_stage > StagedChunkEnum::None {
                        let first_task = holder.tasks[StagedChunkEnum::None as usize + 1];
                        if let Some(node) = self.graph.nodes.get_mut(first_task) {
                            node.in_queue = true;
                        }
                        let mut priority = Self::calc_priority(
                            &self.last_level,
                            &self.last_high_priority,
                            pos,
                            StagedChunkEnum::from(1),
                        );
                        priority.eff_level = priority.eff_level.saturating_sub(50);
                        self.queue.push(TaskHeapNode(priority, first_task));
                    }

                    self.chunk_map.insert(pos, holder);

                    warn!(
                        "Chunk {:?} reset to None and re-queued for regeneration (target: {:?})",
                        pos, target_stage
                    );
                } else {
                    error!("Failed to find holder for failed chunk {:?}", pos);
                }
            }
            RecvChunk::UnsupportedVersion {
                pos: fail_pos,
                error,
            } => {
                error!(
                    "Refusing to load chunk {:?} (leaving stored chunk untouched): {}",
                    fail_pos, error
                );
                self.listener.fail_single_chunk_listeners(fail_pos, &error);
                if let Some(mut holder) = self.chunk_map.remove(&pos) {
                    if !holder.occupied.is_null() {
                        if self.graph.nodes.contains_key(holder.occupied) {
                            self.drop_node(holder.occupied);
                        }
                        holder.occupied = NodeKey::null();
                    }
                    for i in 0..holder.tasks.len() {
                        if !holder.tasks[i].is_null() {
                            self.waiting_for_chunks.remove(&holder.tasks[i]);
                            self.drop_node(holder.tasks[i]);
                            holder.tasks[i] = NodeKey::null();
                        }
                    }
                    holder.current_stage = StagedChunkEnum::None;
                    holder.generator = None;
                    holder.chunk = None;
                    holder.refused = true;
                    // Keep the holder while ticket bookkeeping still tracks a non-None stage.
                    if holder.target_stage != StagedChunkEnum::None
                        || holder.dependency_stage != StagedChunkEnum::None
                    {
                        self.chunk_map.insert(pos, holder);
                    }
                }
            }
        }
        self.running_task_count -= 1;
    }

    // Only the scheduler knows which chunks are loading but not yet visible
    // to gameplay. Queue deletions on the same writer as unload saves.
    fn process_deletions(&self, level: &Level) {
        while let Some((pos, accepted)) = level.pending_deletions.pop() {
            if level.regions().is_closed()
                || self.chunk_map.contains_key(&pos)
                || level.is_chunk_retained(&pos)
            {
                continue;
            }
            let (reply, result) = tokio::sync::oneshot::channel();
            if accepted.send(result).is_err() {
                continue;
            }
            let mut writes = self
                .io_lock
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let count = writes.entry(pos).or_default();
            let Some(next) = count.checked_add(1) else {
                let _ = reply.send(false);
                continue;
            };
            *count = next;
            drop(writes);
            if self
                .io_write
                .blocking_send(ChunkWrite::delete(&self.io_lock, pos, reply))
                .is_err()
            {
                break;
            }
        }
    }

    #[expect(clippy::too_many_lines)]
    fn work(mut self, level: &Arc<Level>) {
        // The shared pool outlives this level. A queued generator callback can
        // still use the level after the scheduler stops waiting for results.
        let generation_jobs = Arc::new(level.generation_stopped.clone().drop_guard());
        debug!(
            "schedule thread start id: {:?} name: {}",
            thread::current().id(),
            thread::current().name().unwrap_or("unknown")
        );
        loop {
            if level.should_unload.swap(false, Relaxed) {
                self.garbage_collect_dependencies();
                self.process_unload_queue(level);
                // SlotMap retains its high-water capacity and dead `occupied_by` edges until
                // reset. Once no nodes or queued/in-flight tasks remain, clear stale holder keys
                // and drop the DAG even while chunks stay loaded.
                if self.queue.is_empty()
                    && self.waiting_for_chunks.is_empty()
                    && self.running_task_count == 0
                    && self.graph.nodes.is_empty()
                    && (self.graph.edges.capacity() > 0 || self.graph.nodes.capacity() > 0)
                {
                    for holder in self.chunk_map.values_mut() {
                        holder.occupied = NodeKey::null();
                        holder.occupied_by = EdgeKey::null();
                        holder.tasks = [NodeKey::null(); StagedChunkEnum::COUNT];
                    }
                    self.graph = DAG::default();
                }
                if self.waiting_for_chunks.is_empty() {
                    self.waiters_by_pos.clear();
                }
                if self.chunk_map.is_empty()
                    && self.queue.is_empty()
                    && self.waiting_for_chunks.is_empty()
                    && self.waiters_by_pos.is_empty()
                    && self.unload_chunks.is_empty()
                    && self.running_task_count == 0
                    && (self.chunk_map.capacity() > 0
                        || self.queue.capacity() > 0
                        || self.waiting_for_chunks.capacity() > 0
                        || self.waiters_by_pos.capacity() > 0
                        || self.unload_chunks.capacity() > 0)
                {
                    self.chunk_map.shrink_to_fit();
                    self.queue.shrink_to_fit();
                    self.waiting_for_chunks.shrink_to_fit();
                    self.waiters_by_pos.shrink_to_fit();
                    self.unload_chunks.shrink_to_fit();
                    self.generation_executor.spawn_broadcast(|| {
                        crate::generation::noise::router::density_volume::clear_density_buffers();
                    });
                }
            }
            let save_requested = level.should_save.swap(false, Relaxed);
            let shutting_down = level.shut_down_chunk_system.load(Relaxed);
            if (save_requested || shutting_down)
                && let Some(hook) = level.chunk_save_hook()
            {
                hook.before_world_save();
            }
            if save_requested {
                self.save_all_chunk(false, level);
            }
            if shutting_down {
                self.closing = true;
                info!("Saving chunks before shutdown...");
                self.garbage_collect_dependencies();
                self.process_unload_queue(level);
                self.save_all_chunk(true, level);
                break;
            }

            self.process_deletions(level);

            // 1. Get latest world state (player moves, etc)
            self.resort_work(level, self.send_level.get());
            let gc_interval = if self.chunk_map.len() > 2048 {
                Duration::from_secs(1)
            } else {
                DEPENDENCY_GC_INTERVAL
            };
            let unload_due = self.last_unload.elapsed() >= std::time::Duration::from_secs(1);
            let dep_gc_due =
                self.dependency_gc_pending && self.last_dependency_gc.elapsed() >= gc_interval;
            // Combine both deadlines so large worlds never run two consecutive full-graph
            // dependency sweeps back-to-back in one iteration.
            if dep_gc_due || unload_due {
                self.garbage_collect_dependencies();
                if unload_due {
                    self.process_unload_queue(level);
                }
                self.check_waiting_tasks();
                if unload_due {
                    self.retry_blocked_stages(level);
                    self.last_unload = std::time::Instant::now();
                }
            }

            // 2. Process all pending chunk results from workers
            while let Ok((pos, data)) = self.recv_chunk.try_recv() {
                self.receive_chunk(pos, data);
            }

            // 3. Re-sort if world state changed or new tasks added
            self.maybe_sort_queue();
            if level.coordinator.callback_active() && !self.last_high_priority.is_empty() {
                self.release_guest_waiters(level);
            }

            // 4. Process ready tasks in the queue (up to max_in_flight)
            let mut io_batch = Vec::with_capacity(16);
            'out2: loop {
                // Drain completed tasks before popping so newly unlocked higher-stage tasks
                // for closer chunks enter the priority queue immediately.
                while let Ok((pos, data)) = self.recv_chunk.try_recv() {
                    self.receive_chunk(pos, data);
                    if self.resort_work(level, self.send_level.get()) {
                        self.queue_dirty = true;
                        if self.high_priority_dirty {
                            break 'out2;
                        }
                    }
                }

                let Some(task) = self.queue.pop() else {
                    break 'out2;
                };

                if level.shut_down_chunk_system.load(Relaxed) {
                    self.closing = true;
                    self.queue.push(task);
                    info!("Shutdown detected during task processing, saving chunks...");
                    self.save_all_chunk(true, level);
                    break 'out2;
                }

                // Cap total in-flight (CPU + IO) tasks so IO reads remain bounded while not
                // starving the CPU generation pool.
                if self.running_task_count >= self.max_in_flight + 64 {
                    self.queue.push(task);
                    break 'out2;
                }

                if let Some(node) = self.graph.nodes.get_mut(task.1) {
                    node.in_queue = false;
                    if node.in_degree != 0 || self.blocked_stages.contains_key(&task.1) {
                        continue;
                    }
                    // A callback may be waiting for this fetch while all normal
                    // slots are held by jobs queued behind it.
                    let guest_slot = u16::from(task.0.eff_level == i8::MIN);
                    if node.stage != StagedChunkEnum::Empty
                        && self.running_gen_count >= self.max_in_flight + guest_slot
                    {
                        node.in_queue = true;
                        self.queue.push(task);
                        break 'out2;
                    }
                    node.in_flight = true;
                    let node = node.clone();

                    // A chunk can be advanced as part of a neighboring task's write cache.
                    // In that case its queued node may survive even though the returned
                    // ProtoChunk has already reached this stage. Dispatching the stale node
                    // would run the same stage twice and trip ProtoChunk's stage invariant.
                    let actual_stage = self
                        .chunk_map
                        .get(&node.pos)
                        .and_then(|holder| holder.chunk.as_ref())
                        .map(Chunk::get_stage_id);
                    if actual_stage.is_some_and(|stage| stage >= node.stage as u8) {
                        if let Some(holder) = self.chunk_map.get_mut(&node.pos) {
                            holder.current_stage = holder
                                .current_stage
                                .max(StagedChunkEnum::from(actual_stage.expect("checked above")));
                            let task_slot = &mut holder.tasks[node.stage as usize];
                            if *task_slot == task.1 {
                                *task_slot = NodeKey::null();
                            }
                        }
                        self.waiting_for_chunks.remove(&task.1);
                        self.drop_node(task.1);
                        continue;
                    }

                    // Cancel/drop task if chunk is out of range or no longer needed by any target/dependency
                    let effective_target = self
                        .chunk_map
                        .get(&node.pos)
                        .map_or(StagedChunkEnum::None, |h| {
                            h.target_stage.max(h.dependency_stage)
                        });

                    if node.stage > effective_target {
                        if let Some(holder) = self.chunk_map.get_mut(&node.pos) {
                            let task_slot = &mut holder.tasks[node.stage as usize];
                            if *task_slot == task.1 {
                                *task_slot = NodeKey::null();
                            }
                        }
                        self.waiting_for_chunks.remove(&task.1);
                        self.drop_node(task.1);
                        continue;
                    }

                    if node.stage == StagedChunkEnum::Empty {
                        self.running_task_count += 1;
                        let holder = self.chunk_map.get_mut(&node.pos).expect("holder exists");
                        debug_assert!(holder.occupied.is_null());
                        debug_assert_eq!(holder.current_stage, StagedChunkEnum::None);
                        let occupy = self.graph.nodes.insert(Node::new(
                            ChunkPos::new(i32::MAX, i32::MAX),
                            StagedChunkEnum::None,
                        ));
                        let effective_target = holder.target_stage.max(holder.dependency_stage);
                        for &task in &holder.tasks
                            [(holder.current_stage as usize + 1)..=(effective_target as usize)]
                        {
                            self.graph.add_edge(occupy, task);
                        }
                        holder.occupied = occupy;

                        io_batch.push(node.pos);
                        if io_batch.len() >= 4
                            && self
                                .io_read
                                .blocking_send(std::mem::take(&mut io_batch))
                                .is_err()
                        {
                            info!("IO read thread closed, saving remaining chunks...");
                            self.save_all_chunk(true, level);
                            break 'out2;
                        }
                    } else {
                        // Send any pending IO batch before starting generation
                        if !io_batch.is_empty()
                            && self
                                .io_read
                                .blocking_send(std::mem::take(&mut io_batch))
                                .is_err()
                        {
                            info!("IO read thread closed, saving remaining chunks...");
                            self.save_all_chunk(true, level);
                            break 'out2;
                        }

                        let generator = self
                            .chunk_map
                            .get(&node.pos)
                            .and_then(|holder| holder.generator.clone())
                            .unwrap_or_else(|| level.world_gen_snapshot());
                        let write_radius = node.stage.get_write_radius();

                        // Pre-validate that every chunk in the read area has its data present
                        // before we snapshot neighbors or swap the write area out.
                        if let Some(missing) = self.first_missing_chunk(node.pos, node.stage) {
                            if let Some(n) = self.graph.nodes.get_mut(task.1) {
                                n.in_queue = false;
                                n.in_flight = false;
                            }
                            self.park_waiting_task(task.1, missing);
                            continue;
                        }

                        let mut cache = Cache::new(
                            node.pos.x - write_radius,
                            node.pos.y - write_radius,
                            write_radius << 1 | 1,
                        );

                        if node.stage == StagedChunkEnum::Surface {
                            let mut neighborhood =
                                SurfaceBiomeNeighborhood::new(node.pos.x, node.pos.y);
                            for dx in -1..=1 {
                                for dz in -1..=1 {
                                    let holder = self
                                        .chunk_map
                                        .get(&node.pos.add_raw(dx, dz))
                                        .expect("surface biome dependency holder exists");
                                    let chunk = holder
                                        .chunk
                                        .as_ref()
                                        .expect("surface biome dependency is available");
                                    assert!(
                                        neighborhood.push_chunk_deferred(chunk),
                                        "surface biome dependency has an incomplete palette"
                                    );
                                }
                            }
                            cache.set_surface_biomes(neighborhood);
                        }

                        let occupy = self.graph.nodes.insert(Node::new(
                            ChunkPos::new(i32::MAX, i32::MAX),
                            StagedChunkEnum::None,
                        ));

                        for dx in -write_radius..=write_radius {
                            for dy in -write_radius..=write_radius {
                                let new_pos = node.pos.add_raw(dx, dy);
                                let holder =
                                    self.chunk_map.get_mut(&new_pos).expect("holder exists");
                                let mut tmp = None;
                                swap(&mut tmp, &mut holder.chunk);
                                let Some(tmp) = tmp else {
                                    panic!(
                                        "Missing chunk for position {:?} while processing generation task for {:?} stage {:?}",
                                        new_pos, node.pos, node.stage
                                    )
                                };
                                match tmp {
                                    Chunk::Level(chunk) => {
                                        cache.chunks.push(Chunk::Level(chunk));
                                    }
                                    Chunk::Proto(chunk) => {
                                        cache.chunks.push(Chunk::Proto(chunk));
                                    }
                                }

                                debug_assert!(holder.occupied.is_null());

                                let mut cur_edge = holder.occupied_by;
                                let mut prev_edge = EdgeKey::null();
                                let mut change_head = None;
                                while !cur_edge.is_null() {
                                    let edge = self.graph.edges.get(cur_edge).expect("edge exists");
                                    if self.graph.nodes.contains_key(edge.to) {
                                        prev_edge = cur_edge;
                                        cur_edge = edge.next;
                                        self.graph.add_edge(occupy, edge.to);
                                    } else {
                                        let next = edge.next;
                                        self.graph.edges.remove(cur_edge);
                                        cur_edge = next;
                                        if prev_edge.is_null() {
                                            change_head = Some(next);
                                        } else {
                                            self.graph
                                                .edges
                                                .get_mut(prev_edge)
                                                .expect("edge exists")
                                                .next = next;
                                        }
                                    }
                                }
                                if let Some(next) = change_head {
                                    holder.occupied_by = next;
                                }

                                holder.occupied = occupy;
                            }
                        }

                        self.running_task_count += 1;
                        self.running_gen_count += 1;
                        let pos = node.pos;
                        let stage = node.stage;
                        // Fuse consecutive single-chunk (radius 0) stages into one worker
                        // invocation so Biomes..=Noise and Surface..=Carvers avoid redundant
                        // channel round-trips and scheduler wakeups.
                        let end_stage = if write_radius == 0
                            && !generator.generator.requires_guest_callback(stage)
                        {
                            let holder = self.chunk_map.get(&pos).expect("holder exists");
                            let effective_target = holder.target_stage.max(holder.dependency_stage);
                            let mut end = stage;
                            while end < effective_target {
                                let next = StagedChunkEnum::from(end as u8 + 1);
                                if next.get_direct_radius() == 0
                                    && next.get_read_radius() == 0
                                    && next.get_write_radius() == 0
                                    && !holder.tasks[next as usize].is_null()
                                    && !generator.generator.requires_guest_callback(next)
                                {
                                    end = next;
                                } else {
                                    break;
                                }
                            }
                            end
                        } else {
                            stage
                        };
                        let send_chunk = self.send_chunk.clone();
                        let level = level.clone();

                        let job = generation_jobs.clone();
                        self.generation_executor.spawn(move || {
                            let worker_level = level.clone();
                            level.coordinator.run_stage(
                                generator,
                                stage,
                                occupy,
                                move |selected| {
                                    let result = match selected {
                                        Ok(generator) => {
                                            crate::chunk_system::worker_logic::run_generation(
                                                pos,
                                                cache,
                                                stage,
                                                end_stage,
                                                &worker_level,
                                                generator,
                                            )
                                        }
                                        Err(error) => {
                                            error!("{error}");
                                            RecvChunk::CallbackUnavailable(cache, stage)
                                        }
                                    };
                                    let _ = send_chunk.send((pos, result));
                                    drop(job);
                                },
                            );
                        });
                    }
                }
            }

            // Flush any remaining IO batch
            if !io_batch.is_empty()
                && self
                    .io_read
                    .blocking_send(std::mem::take(&mut io_batch))
                    .is_err()
            {
                info!("IO read thread closed, saving remaining chunks...");
                self.save_all_chunk(true, level);
            }

            // 5. Wait for work or results
            if self.queue.is_empty() {
                if self.running_task_count > 0 {
                    match self.recv_chunk.recv_timeout(Duration::from_millis(5)) {
                        Ok((pos, data)) => {
                            self.receive_chunk(pos, data);
                            self.resort_work(level, self.send_level.get());
                        }
                        Err(crossbeam::channel::RecvTimeoutError::Timeout) => {
                            // Periodically check LevelChannel for new requests
                            self.resort_work(level, self.send_level.get());
                        }
                        Err(crossbeam::channel::RecvTimeoutError::Disconnected) => break,
                    }
                } else {
                    // No tasks in flight, check for any unblocked waiting tasks or stranded ready tasks
                    if self.dependency_gc_pending {
                        self.garbage_collect_dependencies();
                    }
                    self.check_waiting_tasks();
                    let restored = if self.queue.is_empty() {
                        Self::restore_ready_tasks(
                            &mut self.graph,
                            &mut self.queue,
                            &self.chunk_map,
                            &self.last_level,
                            &self.last_high_priority,
                            &self.waiting_for_chunks,
                            &self.blocked_stages,
                        )
                    } else {
                        0
                    };
                    if restored > 0 || !self.queue.is_empty() {
                        if restored > 0 {
                            debug!(
                                "Restored {restored} stranded ready chunk tasks to generation queue"
                            );
                        }
                        self.maybe_sort_queue();
                        continue;
                    }
                    if self.blocked_stages.is_empty() {
                        debug_assert!(self.debug_check());
                    }
                    debug_assert_eq!(self.running_task_count, 0);
                    let changes = self.send_level.wait_and_get(level);
                    if matches!(changes, (None, None)) {
                        level.world_gen().trim_idle_workers();
                    }
                    self.resort_work(level, changes);
                }
                self.maybe_sort_queue();
            } else if self.running_gen_count >= self.max_in_flight
                || self.running_task_count >= self.max_in_flight + 64
            {
                // Queue has tasks, but we are at maximum in-flight capacity.
                // Wait for an in-flight worker to finish instead of busy-spinning.
                match self.recv_chunk.recv_timeout(Duration::from_millis(5)) {
                    Ok((pos, data)) => {
                        self.receive_chunk(pos, data);
                        self.resort_work(level, self.send_level.get());
                    }
                    Err(crossbeam::channel::RecvTimeoutError::Timeout) => {
                        self.resort_work(level, self.send_level.get());
                    }
                    Err(crossbeam::channel::RecvTimeoutError::Disconnected) => break,
                }
                self.maybe_sort_queue();
            }
        }
        info!(
            "schedule: waiting for {} generation tasks to finish",
            self.running_task_count
        );
        let mut wait_iterations = 0;
        let max_wait_iterations = 100; // 5 seconds max wait
        while self.running_task_count > 0 && wait_iterations < max_wait_iterations {
            if let Ok((pos, data)) = self.recv_chunk.try_recv() {
                self.receive_chunk(pos, data);
                wait_iterations = 0;
            } else {
                wait_iterations += 1;
                if wait_iterations % 20 == 0 {
                    warn!(
                        "Still waiting for {} tasks to complete (waited {}ms)",
                        self.running_task_count,
                        wait_iterations * 50
                    );
                }
                thread::sleep(Duration::from_millis(50));
            }
        }

        if self.running_task_count > 0 {
            warn!(
                "Cancelling {} in-flight generation tasks",
                self.running_task_count
            );
            let mut nodes_to_drop = Vec::new();

            for holder in self.chunk_map.values_mut() {
                for task in &mut holder.tasks {
                    if !task.is_null() {
                        self.waiting_for_chunks.remove(task);
                        nodes_to_drop.push(*task);
                        *task = NodeKey::null();
                    }
                }

                if !holder.occupied.is_null()
                    && let Some(node) = self.graph.nodes.get(holder.occupied)
                    && node.pos.x == i32::MAX
                    && node.pos.y == i32::MAX
                {
                    nodes_to_drop.push(holder.occupied);
                    holder.occupied = NodeKey::null();
                }

                self.graph.drop_edge_chain(holder.occupied_by);
                holder.occupied_by = EdgeKey::null();
            }

            for node_key in nodes_to_drop {
                self.drop_node(node_key);
            }

            self.running_task_count = 0;
            self.running_gen_count = 0;
        }

        drop(self.io_write);

        let unreleased_count = self.graph.nodes.len();
        if unreleased_count > 0 {
            warn!(
                "Cleaning up {} unreleased nodes from incomplete tasks",
                unreleased_count
            );
        }
        self.graph.edges.clear();
    }

    fn debug_check(&self) -> bool {
        if !self.graph.nodes.is_empty() {
            for (key, value) in &self.graph.nodes {
                error!("unrelease node {key:?}: {value:?}");
            }
            panic!("nodes count error");
        }
        for (pos, holder) in &self.chunk_map {
            for i in &holder.tasks {
                debug_assert!(i.is_null());
            }
            debug_assert_eq!(
                holder.target_stage,
                StagedChunkEnum::level_to_stage(
                    *self.last_level.get(pos).unwrap_or(&ChunkLoading::MAX_LEVEL)
                )
            );
            let effective = holder.target_stage.max(holder.dependency_stage);
            debug_assert!(holder.current_stage >= effective);
            debug_assert!(holder.occupied.is_null());
            if holder.current_stage != StagedChunkEnum::None {
                debug_assert_eq!(
                    holder.chunk.as_ref().expect("chunk exists").get_stage_id(),
                    holder.current_stage as u8
                );
            }
        }
        true
    }
}
