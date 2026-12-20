use super::channel::LevelChange;
use super::chunk_holder::ChunkHolder;
use super::chunk_state::{Chunk, StagedChunkEnum};
use super::dag::{DAG, EdgeKey, Node, NodeKey};
use super::generation_cache::{Cache, SurfaceBiomeNeighborhood};
use super::worker_logic::{RecvChunk, io_read_work, io_write_work};
use super::{
    ChunkLevel, ChunkListener, ChunkLoading, ChunkPos, HashMapType, HashSetType, IOLock,
    LevelChannel,
};
use crate::chunk::io::Dirtiable;
use crate::level::{Level, LoadedChunkChange, SyncChunk};
use dashmap::DashMap;
use pumpkin_config::lighting::LightingEngineConfig;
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
    MissingBiome(Box<str>),
    FailedNoise(std::sync::Weak<crate::generation::generator::WorldGenerator>),
}

pub struct GenerationSchedule {
    queue: BinaryHeap<TaskHeapNode>,
    graph: DAG,

    last_level: ChunkLevel,
    last_high_priority: Vec<ChunkPos>,
    send_level: Arc<LevelChannel>,

    public_chunk_map: Arc<DashMap<Vector2<i32>, SyncChunk, FxBuildHasher>>,
    loaded_chunk_changes: Arc<crossbeam::queue::SegQueue<LoadedChunkChange>>,
    chunk_map: HashMap<ChunkPos, ChunkHolder>,
    unload_chunks: HashSetType<ChunkPos>,

    /// Tasks that are graph-ready (`in_degree` == 0) but cannot yet run because
    /// one or more of their required neighbor chunks haven't been delivered yet.
    /// Parked here and re-queued by `check_waiting_tasks()` as chunk data arrives.
    waiting_for_chunks: HashSetType<NodeKey>,
    // Retain the last valid stage until the missing biome or failed generator changes.
    blocked_stages: HashMapType<NodeKey, BlockedStage>,

    io_lock: IOLock,
    running_task_count: u16,
    running_gen_count: u16,
    max_in_flight: u16,
    queue_dirty: bool,
    /// A level change lowered a target stage, so some dependencies may no longer be needed.
    dependency_gc_pending: bool,
    last_dependency_gc: Instant,
    recv_chunk: crossbeam::channel::Receiver<(ChunkPos, RecvChunk)>,
    io_read: tokio::sync::mpsc::Sender<Vec<ChunkPos>>,
    io_write: tokio::sync::mpsc::Sender<Vec<(ChunkPos, Chunk)>>,
    send_chunk: crossbeam::channel::Sender<(ChunkPos, RecvChunk)>,
    listener: Arc<ChunkListener>,
    lighting_config: LightingEngineConfig,
    last_unload: std::time::Instant,
    generation_pool: Arc<rayon::ThreadPool>,
}

impl GenerationSchedule {
    fn publish_chunk(&self, pos: ChunkPos, chunk: SyncChunk) -> Option<SyncChunk> {
        let previous = self.public_chunk_map.insert(pos, chunk);
        if previous.is_none() {
            self.loaded_chunk_changes
                .push(LoadedChunkChange::Loaded(pos));
        }
        previous
    }

    fn unpublish_chunk(&self, pos: ChunkPos) -> Option<SyncChunk> {
        let removed = self.public_chunk_map.remove(&pos).map(|(_, chunk)| chunk);
        if removed.is_some() {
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

        level.chunk_system_tasks.spawn(io_write_work(
            recv_write_io,
            level.clone(),
            io_lock.clone(),
        ));

        let cpus = thread::available_parallelism().map_or(1, std::num::NonZero::get);
        let gen_threads = (cpus / 2).clamp(2, 16);
        let generation_pool = Arc::new(
            rayon::ThreadPoolBuilder::new()
                .num_threads(gen_threads)
                .thread_name(|i| format!("ChunkGen-{i}"))
                .build()
                .expect("Failed to build Chunk Generation ThreadPool"),
        );
        let max_in_flight = (gen_threads * 2) as u16;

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
                    public_chunk_map: level_sched.loaded_chunks.clone(),
                    loaded_chunk_changes: level_sched.loaded_chunk_changes.clone(),
                    unload_chunks: HashSetType::default(),
                    waiting_for_chunks: HashSetType::default(),
                    blocked_stages: HashMapType::default(),
                    io_lock,
                    running_task_count: 0,
                    running_gen_count: 0,
                    max_in_flight,
                    queue_dirty: false,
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
                    generation_pool,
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

    /// TODO: will remove at some point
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

    /// Ensure that the dependency chain for `req_stage` exists on `holder` (for chunk at
    /// `chunk_pos`) and wire it to depend on `dependency_task`.
    ///
    /// Bumps `holder.dependency_stage` (NOT `target_stage`) to at least `req_stage` so
    /// that neighbor chunks pulled in as generation dependencies are not discarded before
    /// their dependency is satisfied. `target_stage` is left alone so the level-change
    /// bookkeeping invariant (`old_stage == holder.target_stage`) is never violated.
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

        // Bump dependency_stage so this chunk's IO/generation tasks are scheduled and
        // kept alive even if target_stage is None (outside player view radius).
        // We deliberately do NOT touch target_stage — that field is owned by resort_work
        // and must match the level-change bookkeeping or the debug_assert will fire.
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

        // If req_stage is already satisfied, dependency_task doesn't need to wait —
        // it was only blocked on `occupied` (handled above) and the stage itself is done.
        // Do NOT add an edge here: tasks[req_stage] is null (completed and dropped).
        if holder.current_stage >= req_stage {
            return newly_created;
        }

        // Wire req_stage task → dependency_task so dependency_task can't run until
        // this chunk reaches req_stage. tasks[req_stage] is guaranteed non-null here:
        // effective_target >= req_stage (we just set dependency_stage = req_stage) and
        // current_stage < req_stage, so the task was created in the loop above (or
        // already existed).
        let req_end = req_stage as u8 as usize;
        let ano_task = holder.tasks[req_end];
        debug_assert!(
            !ano_task.is_null(),
            "holder.tasks[req_stage] must not be null before adding edge"
        );
        graph.add_edge(ano_task, dependency_task);

        newly_created
    }

    fn is_task_ready(&self, pos: ChunkPos, stage: StagedChunkEnum) -> bool {
        let read_radius = stage.get_read_radius();
        (-read_radius..=read_radius).all(|dx| {
            (-read_radius..=read_radius).all(|dy| {
                self.chunk_map
                    .get(&pos.add_raw(dx, dy))
                    .is_some_and(|h| h.chunk.is_some())
            })
        })
    }

    /// Returns a refused neighbor whose data does not meet the stage required by this task.
    fn refused_dependency(&self, pos: ChunkPos, stage: StagedChunkEnum) -> Option<ChunkPos> {
        let read_radius = stage.get_read_radius();
        let dependencies = stage.get_direct_dependencies();

        for dx in -read_radius..=read_radius {
            for dy in -read_radius..=read_radius {
                let distance = dx.abs().max(dy.abs()) as usize;
                let Some(&required_stage) = dependencies.get(distance) else {
                    continue;
                };

                let neighbor = pos.add_raw(dx, dy);
                if self
                    .chunk_map
                    .get(&neighbor)
                    .is_some_and(|holder| holder.refused && holder.current_stage < required_stage)
                {
                    return Some(neighbor);
                }
            }
        }
        None
    }

    /// Collect `root` and every node reachable through outgoing dependency edges.
    fn collect_dependent_nodes(&self, root: NodeKey) -> Vec<NodeKey> {
        let mut ordered = Vec::new();
        let mut stack = vec![root];
        let mut seen = HashSetType::default();
        while let Some(key) = stack.pop() {
            if !seen.insert(key) {
                continue;
            }
            let Some(node) = self.graph.nodes.get(key) else {
                continue;
            };
            ordered.push(key);
            let mut edge = node.edge;
            while !edge.is_null() {
                let Some(link) = self.graph.edges.get(edge) else {
                    break;
                };
                stack.push(link.to);
                edge = link.next;
            }
        }
        ordered
    }

    /// Remove a node and its outgoing edges without queueing dependents as complete.
    fn remove_node_keep_edges_unsatisfied(&mut self, node: NodeKey) {
        self.blocked_stages.remove(&node);
        self.waiting_for_chunks.remove(&node);
        let Some(old) = self.graph.nodes.remove(node) else {
            return;
        };
        let mut edge = old.edge;
        while !edge.is_null() {
            let cur = self.graph.edges.remove(edge).expect("edge exists");
            edge = cur.next;
        }
    }

    /// Fail listeners and cancel a generation task that can never become ready because a
    /// dependency chunk was refused (unsupported version). Preserves the refused chunk's
    /// stored data. Propagates dependency failure to successor generation stages so they
    /// neither run nor remain stuck on a stale `in_degree`. Empty (disk-read) tasks are
    /// left in place so pending IO can still satisfy requests.
    fn fail_task_for_refused_dependency(&mut self, node_key: NodeKey, error: &str) {
        if !self.graph.nodes.contains_key(node_key) {
            self.waiting_for_chunks.remove(&node_key);
            return;
        }

        let dependents = self.collect_dependent_nodes(node_key);
        let mut failed_positions = HashSetType::default();
        let mut to_remove = Vec::new();
        let mut disk_reads_to_release = Vec::new();

        for key in dependents {
            let Some(node) = self.graph.nodes.get(key) else {
                continue;
            };
            // Pending disk reads can still load stored data; only release the edge.
            if node.stage == StagedChunkEnum::Empty && key != node_key {
                disk_reads_to_release.push(key);
                continue;
            }
            failed_positions.insert(node.pos);
            to_remove.push((key, node.pos, node.stage));
        }

        // Positions whose own Empty disk-read is still pending can still satisfy a Full
        // fetch. Empty is often an *ancestor* of a cancelled generation stage, so it does
        // not appear in the outgoing-edge successor walk — also check each holder's Empty
        // task / occupancy, not only Empty nodes found as edge successors.
        let mut pending_disk_read_positions = HashSetType::default();
        for key in &disk_reads_to_release {
            if let Some(node) = self.graph.nodes.get(*key) {
                pending_disk_read_positions.insert(node.pos);
            }
        }
        for pos in &failed_positions {
            if pending_disk_read_positions.contains(pos) {
                continue;
            }
            if let Some(holder) = self.chunk_map.get(pos) {
                let empty_slot = holder.tasks[StagedChunkEnum::Empty as usize];
                let empty_pending = (!empty_slot.is_null()
                    && self.graph.nodes.contains_key(empty_slot))
                    || (!holder.occupied.is_null()
                        && self
                            .graph
                            .nodes
                            .get(holder.occupied)
                            .is_some_and(|n| n.stage == StagedChunkEnum::Empty));
                if empty_pending {
                    pending_disk_read_positions.insert(*pos);
                }
            }
        }

        for pos in &failed_positions {
            if pending_disk_read_positions.contains(pos) {
                // The refused chunk may lie outside this position's own read area, so keep
                // the error for the read's completion instead of re-deriving it there.
                if let Some(holder) = self.chunk_map.get_mut(pos) {
                    holder.deferred_dependency_error = Some(error.to_string());
                }
                continue;
            }
            self.listener.fail_single_chunk_listeners(*pos, error);
            // So a later fetch fails new listeners even on priority-only ticket updates.
            if let Some(holder) = self.chunk_map.get_mut(pos) {
                holder.refused = true;
            }
        }

        for (key, pos, stage) in to_remove {
            if let Some(holder) = self.chunk_map.get_mut(&pos)
                && holder.tasks[stage as usize] == key
            {
                holder.tasks[stage as usize] = NodeKey::null();
            }
            self.remove_node_keep_edges_unsatisfied(key);
        }

        // Detach Empty successors from the cancelled prerequisite without failing them.
        for key in disk_reads_to_release {
            if let Some(node) = self.graph.nodes.get_mut(key) {
                debug_assert!(node.in_degree >= 1);
                node.in_degree = node.in_degree.saturating_sub(1);
                if node.in_degree == 0 && !node.in_queue && !self.blocked_stages.contains_key(&key)
                {
                    node.in_queue = true;
                    let priority = Self::calc_priority(
                        &self.last_level,
                        &self.last_high_priority,
                        node.pos,
                        node.stage,
                    );
                    self.queue.push(TaskHeapNode(priority, key));
                }
            }
        }
    }

    /// A refused-dependency cancellation keeps a position's pending Empty read (and its
    /// listeners) but deletes the generation nodes above it. If that read comes back as a
    /// `ProtoChunk`, nothing is left to publish it or to answer the listeners, so fail them
    /// here instead of letting the fetch (and its force ticket) wait forever. Work that is
    /// still queued, or that was never blocked by a refused neighbor, is left alone.
    fn fail_fetch_stranded_by_refused_dependency(
        &mut self,
        pos: ChunkPos,
        deferred_error: Option<String>,
    ) {
        let Some(holder) = self.chunk_map.get(&pos) else {
            return;
        };
        if holder.refused {
            return;
        }
        let deferred_error = deferred_error.or_else(|| holder.deferred_dependency_error.clone());
        let first = holder.current_stage as usize + 1;
        let last = holder.target_stage.max(holder.dependency_stage) as usize;
        let has_live_work = first <= last
            && (first..=last).any(|i| {
                let task = holder.tasks[i];
                !task.is_null() && self.graph.nodes.contains_key(task)
            });
        if has_live_work {
            if let Some(error) = deferred_error
                && let Some(holder) = self.chunk_map.get_mut(&pos)
            {
                holder.deferred_dependency_error = Some(error);
            }
            return;
        }
        let error = deferred_error.or_else(|| {
            (first..=last)
                .find_map(|i| {
                    let stage = u8::try_from(i).ok().map(StagedChunkEnum::from)?;
                    self.refused_dependency(pos, stage)
                })
                .map(|refused_pos| {
                    format!("Dependency chunk {refused_pos:?} has an unsupported version")
                })
        });
        if let Some(error) = error {
            self.listener.fail_single_chunk_listeners(pos, &error);
            if let Some(holder) = self.chunk_map.get_mut(&pos) {
                holder.deferred_dependency_error = None;
                holder.refused = true;
            }
        }
    }

    fn recheck_deferred_dependency_errors(&mut self) {
        let positions: Vec<ChunkPos> = self
            .chunk_map
            .iter()
            .filter(|(_, holder)| holder.deferred_dependency_error.is_some())
            .map(|(key, _)| *key)
            .collect();
        for pos in positions {
            self.fail_fetch_stranded_by_refused_dependency(pos, None);
        }
    }

    /// After a chunk is refused, fail any parked generation tasks that required it.
    fn fail_dependents_of_refused_chunk(&mut self, refused_pos: ChunkPos, error: &str) {
        let waiting_keys: Vec<NodeKey> = self.waiting_for_chunks.iter().copied().collect();
        for node_key in waiting_keys {
            let Some(node) = self.graph.nodes.get(node_key) else {
                self.waiting_for_chunks.remove(&node_key);
                continue;
            };
            let read_radius = node.stage.get_read_radius();
            let depends = (-read_radius..=read_radius).any(|dx| {
                (-read_radius..=read_radius).any(|dy| node.pos.add_raw(dx, dy) == refused_pos)
            });
            if depends {
                self.fail_task_for_refused_dependency(node_key, error);
            }
        }
    }

    /// Check if any tasks parked in `waiting_for_chunks` now have all their neighbor
    /// chunk data available, and re-queue them if so.
    /// Must be called after every `receive_chunk` call.
    fn check_waiting_tasks(&mut self) {
        if self.waiting_for_chunks.is_empty() {
            return;
        }

        let mut now_ready: Vec<NodeKey> = Vec::new();
        let mut stale: Vec<NodeKey> = Vec::new();
        let mut refused: Vec<(NodeKey, ChunkPos)> = Vec::new();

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

            if let Some(refused_pos) = self.refused_dependency(node.pos, node.stage) {
                refused.push((node_key, refused_pos));
                continue;
            }

            if self.is_task_ready(node.pos, node.stage) && node.in_degree == 0 {
                self.waiting_for_chunks.remove(&node_key);
                now_ready.push(node_key);
            }
        }

        for (node_key, refused_pos) in refused {
            self.fail_task_for_refused_dependency(
                node_key,
                &format!("Dependency chunk {refused_pos:?} has an unsupported version"),
            );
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
    fn resort_work(&mut self, new_data: (Option<LevelChange>, Option<Vec<ChunkPos>>)) -> bool {
        if new_data.0.is_none() && new_data.1.is_none() {
            return false;
        }
        if let Some(high_priority) = new_data.1 {
            self.last_high_priority = high_priority;
            self.queue_dirty = true;
        }
        // Refused holders may have new single-chunk listeners from a second fetch.
        // Run on every update (priority-only and combined level+priority), not only the
        // priority-only branch — set_both sends both and would otherwise skip this.
        for (pos, holder) in &self.chunk_map {
            if holder.refused {
                self.listener
                    .fail_single_chunk_listeners(*pos, "Chunk has an unsupported DataVersion");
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
                    // Match ordinary unload: keep the holder while an IO occupancy is still
                    // outstanding so receive_chunk does not panic on a missing holder.
                    if holder.dependency_stage != StagedChunkEnum::None
                        || !holder.occupied.is_null()
                    {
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
                                self.publish_chunk(pos, chunk.clone());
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
                let radius = stage.get_direct_radius();
                if radius == 0 {
                    continue;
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
            let finishing = holder.public.then(|| {
                level
                    .finishing_veins
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            });
            if finishing
                .as_ref()
                .is_some_and(|reserved| reserved.contains(&pos))
            {
                self.chunk_map.insert(pos, holder);
                self.unload_chunks.insert(pos);
                continue;
            }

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
                self.unpublish_chunk(pos);
                holder.public = false;
            }
            drop(finishing);

            if let Some(chunk) = holder.chunk {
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
        if let Err(e) = self.io_write.blocking_send(chunks) {
            super::worker_logic::release_chunk_writes(
                &self.io_lock,
                e.0.iter().map(|(pos, _)| *pos),
            );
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

        if let Err(e) = self.io_write.blocking_send(chunks) {
            super::worker_logic::release_chunk_writes(
                &self.io_lock,
                e.0.iter().map(|(pos, _)| *pos),
            );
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
                BlockedStage::MissingBiome(name) => crate::biome::custom::id(name).is_none(),
                BlockedStage::FailedNoise(generator) => {
                    std::ptr::eq(generator.as_ptr(), Arc::as_ptr(&level.world_gen.load()))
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
        // returning task's stage. Drop every scheduled task satisfied by the returned data,
        // including that task's stale in-flight node.
        for task in &mut holder.tasks[(StagedChunkEnum::None as usize + 1)..=(stage as usize)] {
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
            RecvChunk::IO(chunk) => {
                let Some(mut holder) = self.chunk_map.remove(&pos) else {
                    warn!(
                        "receive_chunk(IO): no holder for {:?}; dropping late result",
                        pos
                    );
                    self.running_task_count = self.running_task_count.saturating_sub(1);
                    return;
                };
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
                    Chunk::Level(data) => {
                        self.apply_lighting_override(data);
                        let result = self.publish_chunk(pos, data.clone());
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
                    Chunk::Proto(_) => {
                        if holder.public {
                            debug!(
                                "Chunk {:?} downgraded to Proto for relighting, marking as non-public",
                                pos
                            );
                            self.unpublish_chunk(pos);
                            holder.public = false;
                        }
                    }
                }
                let loaded_proto = matches!(chunk, Chunk::Proto(_));
                if matches!(chunk, Chunk::Level(_)) {
                    holder.deferred_dependency_error = None;
                }
                let deferred_error = holder.deferred_dependency_error.clone();
                holder.chunk = Some(chunk);
                self.chunk_map.insert(pos, holder);
                if loaded_proto {
                    self.fail_fetch_stranded_by_refused_dependency(pos, deferred_error);
                }

                // A new chunk arrived — unblock any waiting generation tasks
                self.check_waiting_tasks();
                self.recheck_deferred_dependency_errors();
            }
            RecvChunk::MissingCustomBiome(name) => {
                warn!("Chunk {pos:?} is waiting for custom biome {name}");
                self.park_stage(
                    pos,
                    StagedChunkEnum::Empty,
                    BlockedStage::MissingBiome(name),
                    None,
                );
            }
            RecvChunk::NoiseFailed(mut cache, generator) => {
                // Noise owns only the center. Retrying a fuel-exhausted worker immediately
                // would keep the scheduler busy and never release dependent requests.
                self.running_gen_count -= 1;
                warn!("Custom noise failed without a fallback at {pos:?}");
                self.park_stage(
                    pos,
                    StagedChunkEnum::Noise,
                    BlockedStage::FailedNoise(generator),
                    cache.chunks.pop(),
                );
            }
            RecvChunk::Generation(data) => {
                let mut dx = 0;
                let mut dy = 0;
                for chunk in data.chunks {
                    let new_pos = ChunkPos::new(data.x + dx, data.z + dy);
                    match chunk {
                        Chunk::Level(chunk) => {
                            let mut holder =
                                self.chunk_map.remove(&new_pos).expect("holder exists");
                            let stage = StagedChunkEnum::Full;
                            if new_pos == pos {
                                holder.deferred_dependency_error = None;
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

                                let was_public = holder.public;
                                self.apply_lighting_override(&chunk);
                                let public_chunk = chunk.clone();
                                if was_public {
                                    self.publish_chunk(new_pos, public_chunk);
                                    info!(
                                        "Notifying players: regenerated chunk at {:?} (was already public)",
                                        new_pos
                                    );
                                    self.listener.process_new_chunk(new_pos, &chunk);
                                    holder.chunk = Some(Chunk::Level(chunk));
                                } else {
                                    holder.chunk = Some(Chunk::Level(chunk));
                                    let result = self.publish_chunk(new_pos, public_chunk);
                                    holder.public = true;
                                    if result.is_some() {
                                        warn!(
                                            "public_chunk_map.insert returned existing chunk for {new_pos:?}"
                                        );
                                    }
                                    if let Some(pc) = self.public_chunk_map.get(&new_pos) {
                                        trace!(
                                            "Notifying players: new chunk at {:?} (generation complete)",
                                            new_pos
                                        );
                                        self.listener.process_new_chunk(new_pos, &pc);
                                    } else {
                                        error!(
                                            "CRITICAL: Failed to retrieve chunk {:?} from public_chunk_map immediately after insert!",
                                            new_pos
                                        );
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

                // Neighbor chunks returned to holders — unblock waiting tasks
                self.check_waiting_tasks();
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
                    holder.chunk = None;
                    holder.refused = true;
                    // Keep the holder while ticket bookkeeping still tracks a non-None stage.
                    if holder.target_stage != StagedChunkEnum::None
                        || holder.dependency_stage != StagedChunkEnum::None
                    {
                        self.chunk_map.insert(pos, holder);
                    }
                }
                // Dependent generation requests park in waiting_for_chunks until neighbors
                // have data. A refused chunk never provides data, so fail those listeners
                // instead of leaving them pending until restart.
                self.fail_dependents_of_refused_chunk(
                    fail_pos,
                    &format!("Dependency chunk {fail_pos:?} refused: {error}"),
                );
            }
        }
        self.recheck_deferred_dependency_errors();
        self.running_task_count -= 1;
    }

    #[expect(clippy::too_many_lines)]
    fn work(mut self, level: &Arc<Level>) {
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
                if self.chunk_map.is_empty()
                    && self.queue.is_empty()
                    && self.waiting_for_chunks.is_empty()
                    && self.unload_chunks.is_empty()
                    && self.running_task_count == 0
                    && (self.chunk_map.capacity() > 0
                        || self.queue.capacity() > 0
                        || self.waiting_for_chunks.capacity() > 0
                        || self.unload_chunks.capacity() > 0)
                {
                    self.chunk_map.shrink_to_fit();
                    self.queue.shrink_to_fit();
                    self.waiting_for_chunks.shrink_to_fit();
                    self.unload_chunks.shrink_to_fit();
                    self.generation_pool.spawn_broadcast(|_| {
                        crate::generation::noise::router::density_volume::clear_density_buffers();
                    });
                }
            }
            if level.should_save.swap(false, Relaxed) {
                self.save_all_chunk(false, level);
            }
            if level.shut_down_chunk_system.load(Relaxed) {
                info!("Saving chunks before shutdown...");
                self.garbage_collect_dependencies();
                self.process_unload_queue(level);
                self.save_all_chunk(true, level);
                break;
            }

            // 1. Get latest world state (player moves, etc)
            if self.resort_work(self.send_level.get()) {
                self.check_waiting_tasks();
            }
            if self.dependency_gc_pending
                && self.last_dependency_gc.elapsed() >= DEPENDENCY_GC_INTERVAL
            {
                self.garbage_collect_dependencies();
                self.check_waiting_tasks();
            }

            // Process unload queue periodically (every 1 second) to batch writes together
            // and act as a brief memory cache if a player walks back into the chunk.
            // This must run even when the queue is empty: `garbage_collect_dependencies`
            // is what puts stale dependency holders into the queue in the first place.
            if self.last_unload.elapsed() >= std::time::Duration::from_secs(1) {
                self.garbage_collect_dependencies();
                self.process_unload_queue(level);
                self.check_waiting_tasks();
                self.retry_blocked_stages(level);
                self.last_unload = std::time::Instant::now();
            }

            // 2. Process all pending chunk results from workers
            while let Ok((pos, data)) = self.recv_chunk.try_recv() {
                self.receive_chunk(pos, data);
            }

            // 3. Re-sort if world state changed or new tasks added
            if self.queue_dirty {
                self.sort_queue();
                self.queue_dirty = false;
            }

            // 4. Process ready tasks in the queue (up to max_in_flight)
            let mut io_batch = Vec::with_capacity(16);
            'out2: loop {
                // Drain completed tasks before popping so newly unlocked higher-stage tasks
                // for closer chunks enter the priority queue immediately.
                while let Ok((pos, data)) = self.recv_chunk.try_recv() {
                    self.receive_chunk(pos, data);
                    if self.resort_work(self.send_level.get()) {
                        self.check_waiting_tasks();
                        self.queue_dirty = true;
                        break 'out2;
                    }
                }

                let Some(task) = self.queue.pop() else {
                    break 'out2;
                };

                if level.shut_down_chunk_system.load(Relaxed) {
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
                    if node.stage != StagedChunkEnum::Empty
                        && self.running_gen_count >= self.max_in_flight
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

                        let write_radius = node.stage.get_write_radius();

                        // Pre-validate that every chunk in the read area has its data present
                        // before we snapshot neighbors or swap the write area out.
                        if !self.is_task_ready(node.pos, node.stage) {
                            if let Some(refused_pos) = self.refused_dependency(node.pos, node.stage)
                            {
                                if let Some(n) = self.graph.nodes.get_mut(task.1) {
                                    n.in_queue = false;
                                    n.in_flight = false;
                                }
                                self.fail_task_for_refused_dependency(
                                    task.1,
                                    &format!(
                                        "Dependency chunk {refused_pos:?} has an unsupported version"
                                    ),
                                );
                                continue;
                            }
                            if let Some(n) = self.graph.nodes.get_mut(task.1) {
                                n.in_queue = false;
                                n.in_flight = false;
                            }
                            self.waiting_for_chunks.insert(task.1);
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
                                        neighborhood.push_chunk(chunk),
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
                        let send_chunk = self.send_chunk.clone();
                        let level = level.clone();

                        self.generation_pool.spawn(move || {
                            let result = crate::chunk_system::worker_logic::run_generation(
                                pos, cache, stage, &level,
                            );
                            let _ = send_chunk.send((pos, result));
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
                            if self.resort_work(self.send_level.get()) {
                                self.check_waiting_tasks();
                            }
                        }
                        Err(crossbeam::channel::RecvTimeoutError::Timeout) => {
                            // Periodically check LevelChannel for new requests
                            if self.resort_work(self.send_level.get()) {
                                self.check_waiting_tasks();
                            }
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
                        if self.queue_dirty {
                            self.sort_queue();
                            self.queue_dirty = false;
                        }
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
                    if self.resort_work(changes) {
                        self.check_waiting_tasks();
                    }
                }
                if self.queue_dirty {
                    self.sort_queue();
                    self.queue_dirty = false;
                }
            } else if self.running_gen_count >= self.max_in_flight
                || self.running_task_count >= self.max_in_flight + 64
            {
                // Queue has tasks, but we are at maximum in-flight capacity.
                // Wait for an in-flight worker to finish instead of busy-spinning.
                match self.recv_chunk.recv_timeout(Duration::from_millis(5)) {
                    Ok((pos, data)) => {
                        self.receive_chunk(pos, data);
                        if self.resort_work(self.send_level.get()) {
                            self.check_waiting_tasks();
                        }
                    }
                    Err(crossbeam::channel::RecvTimeoutError::Timeout) => {
                        if self.resort_work(self.send_level.get()) {
                            self.check_waiting_tasks();
                        }
                    }
                    Err(crossbeam::channel::RecvTimeoutError::Disconnected) => break,
                }
                if self.queue_dirty {
                    self.sort_queue();
                    self.queue_dirty = false;
                }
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
            // Refused holders keep their ticket target but no longer generate.
            debug_assert!(holder.refused || holder.current_stage >= effective);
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

#[cfg(test)]
mod refused_dependency_tests {
    use super::*;
    use tokio::sync::oneshot::error::TryRecvError;

    const DEPENDENCY_ERROR: &str = "Dependency chunk (5, 5) has an unsupported version";

    fn test_schedule() -> GenerationSchedule {
        let (send_chunk, recv_chunk) = crossbeam::channel::unbounded();
        let (io_read, _) = tokio::sync::mpsc::channel(1);
        let (io_write, _) = tokio::sync::mpsc::channel(1);
        GenerationSchedule {
            queue: BinaryHeap::new(),
            graph: DAG::default(),
            last_level: ChunkLevel::default(),
            last_high_priority: Vec::new(),
            send_level: Arc::new(LevelChannel::new()),
            public_chunk_map: Arc::new(DashMap::with_hasher(FxBuildHasher)),
            loaded_chunk_changes: Arc::new(crossbeam::queue::SegQueue::new()),
            chunk_map: HashMap::default(),
            unload_chunks: HashSetType::default(),
            waiting_for_chunks: HashSetType::default(),
            blocked_stages: HashMapType::default(),
            io_lock: IOLock::default(),
            running_task_count: 0,
            running_gen_count: 0,
            max_in_flight: 1,
            queue_dirty: false,
            dependency_gc_pending: false,
            last_dependency_gc: Instant::now(),
            recv_chunk,
            io_read,
            io_write,
            send_chunk,
            listener: Arc::new(ChunkListener::new()),
            lighting_config: LightingEngineConfig::default(),
            last_unload: Instant::now(),
            generation_pool: Arc::new(
                rayon::ThreadPoolBuilder::new()
                    .num_threads(1)
                    .build()
                    .expect("thread pool"),
            ),
        }
    }

    /// A position whose own Empty disk read is still pending and which wants Full, with a
    /// Biomes task queued above that read.
    fn add_pending_read_holder(
        schedule: &mut GenerationSchedule,
        pos: ChunkPos,
    ) -> (NodeKey, NodeKey) {
        let empty = schedule
            .graph
            .nodes
            .insert(Node::new(pos, StagedChunkEnum::Empty));
        let biomes = schedule
            .graph
            .nodes
            .insert(Node::new(pos, StagedChunkEnum::Biomes));
        let mut holder = ChunkHolder {
            target_stage: StagedChunkEnum::Full,
            current_stage: StagedChunkEnum::None,
            ..Default::default()
        };
        holder.tasks[StagedChunkEnum::Empty as usize] = empty;
        holder.tasks[StagedChunkEnum::Biomes as usize] = biomes;
        schedule.chunk_map.insert(pos, holder);
        (empty, biomes)
    }

    #[test]
    fn refusal_during_pending_read_reaches_every_fetch() {
        let mut schedule = test_schedule();
        let pos = ChunkPos::new(0, 0);
        let mut first = schedule.listener.add_single_chunk_listener(pos);
        let (empty, biomes) = add_pending_read_holder(&mut schedule, pos);

        schedule.fail_task_for_refused_dependency(biomes, DEPENDENCY_ERROR);

        // The read can still return a Full chunk, so the fetch stays pending and the error is
        // kept on the holder.
        let holder = &schedule.chunk_map[&pos];
        assert_eq!(
            holder.deferred_dependency_error.as_deref(),
            Some(DEPENDENCY_ERROR)
        );
        assert!(!holder.refused);
        assert!(holder.tasks[StagedChunkEnum::Biomes as usize].is_null());
        assert!(!holder.tasks[StagedChunkEnum::Empty as usize].is_null());
        assert!(matches!(first.try_recv(), Err(TryRecvError::Empty)));

        // The read completes with a ProtoChunk, as `receive_chunk` would handle it.
        let mut holder = schedule.chunk_map.remove(&pos).expect("holder");
        holder.current_stage = StagedChunkEnum::Empty;
        holder.tasks[StagedChunkEnum::Empty as usize] = NodeKey::null();
        let deferred = holder.deferred_dependency_error.take();
        schedule.graph.nodes.remove(empty);
        schedule.chunk_map.insert(pos, holder);
        schedule.fail_fetch_stranded_by_refused_dependency(pos, deferred);

        let Ok(Err(error)) = first.try_recv() else {
            panic!("the first fetch was not failed with the dependency error");
        };
        assert_eq!(error, DEPENDENCY_ERROR);
        assert!(schedule.chunk_map[&pos].refused);

        // A later fetch with no level change is answered by the priority-only update.
        let mut second = schedule.listener.add_single_chunk_listener(pos);
        schedule.resort_work((None, Some(Vec::new())));
        let Ok(Err(error)) = second.try_recv() else {
            panic!("the second fetch was not answered");
        };
        assert_eq!(error, "Chunk has an unsupported DataVersion");
    }

    #[test]
    fn proto_read_rechecks_deferred_error_after_remaining_work_finishes() {
        let mut schedule = test_schedule();
        let pos = ChunkPos::new(0, 0);
        let mut listener = schedule.listener.add_single_chunk_listener(pos);
        let live_task = schedule
            .graph
            .nodes
            .insert(Node::new(pos, StagedChunkEnum::Biomes));
        let mut holder = ChunkHolder {
            target_stage: StagedChunkEnum::Full,
            current_stage: StagedChunkEnum::Empty,
            deferred_dependency_error: Some(DEPENDENCY_ERROR.to_string()),
            ..Default::default()
        };
        holder.tasks[StagedChunkEnum::Biomes as usize] = live_task;
        schedule.chunk_map.insert(pos, holder);

        schedule.recheck_deferred_dependency_errors();
        assert!(matches!(listener.try_recv(), Err(TryRecvError::Empty)));
        assert!(schedule.chunk_map[&pos].deferred_dependency_error.is_some());

        let mut holder = schedule.chunk_map.remove(&pos).expect("holder");
        holder.tasks[StagedChunkEnum::Biomes as usize] = NodeKey::null();
        holder.current_stage = StagedChunkEnum::Biomes;
        schedule.graph.nodes.remove(live_task);
        schedule.chunk_map.insert(pos, holder);
        schedule.recheck_deferred_dependency_errors();

        let Ok(Err(error)) = listener.try_recv() else {
            panic!("the fetch was not failed after remaining work finished");
        };
        assert_eq!(error, DEPENDENCY_ERROR);
        assert!(schedule.chunk_map[&pos].refused);
    }

    #[test]
    fn generation_completion_rechecks_deferred_error_after_work_finishes() {
        use crate::generation::{get_world_gen, proto_chunk::ProtoChunk};
        use pumpkin_util::world_seed::Seed;

        let mut schedule = test_schedule();
        let pos = ChunkPos::new(0, 0);
        let mut listener = schedule.listener.add_single_chunk_listener(pos);

        let live_task = schedule
            .graph
            .nodes
            .insert(Node::new(pos, StagedChunkEnum::Biomes));
        let mut holder = ChunkHolder {
            target_stage: StagedChunkEnum::Full,
            current_stage: StagedChunkEnum::Empty,
            deferred_dependency_error: Some(DEPENDENCY_ERROR.to_string()),
            ..Default::default()
        };
        holder.tasks[StagedChunkEnum::Biomes as usize] = live_task;
        schedule.chunk_map.insert(pos, holder);
        schedule.running_task_count = 1;
        schedule.running_gen_count = 1;

        let world_gen = get_world_gen(
            Seed(42),
            pumpkin_data::dimension::Dimension::OVERWORLD,
            false,
            Vec::new(),
            String::new(),
        );
        let mut proto = ProtoChunk::new(pos.x, pos.y, &world_gen);
        proto.stage = StagedChunkEnum::Biomes;
        let mut cache = Cache::new(pos.x, pos.y, 1);
        cache.chunks.push(Chunk::Proto(Box::new(proto)));

        schedule.receive_chunk(pos, RecvChunk::Generation(cache));

        let Ok(Err(error)) = listener.try_recv() else {
            panic!("generation completion did not recheck the deferred refusal");
        };
        assert_eq!(error, DEPENDENCY_ERROR);
        assert!(schedule.chunk_map[&pos].refused);
    }

    #[test]
    fn proto_read_keeps_viable_work_instead_of_failing_the_fetch() {
        let mut schedule = test_schedule();
        let pos = ChunkPos::new(0, 0);
        let mut listener = schedule.listener.add_single_chunk_listener(pos);
        let live_task = schedule
            .graph
            .nodes
            .insert(Node::new(pos, StagedChunkEnum::Biomes));
        let mut holder = ChunkHolder {
            target_stage: StagedChunkEnum::Full,
            current_stage: StagedChunkEnum::Empty,
            ..Default::default()
        };
        holder.tasks[StagedChunkEnum::Biomes as usize] = live_task;
        schedule.chunk_map.insert(pos, holder);

        schedule.fail_fetch_stranded_by_refused_dependency(pos, Some(DEPENDENCY_ERROR.to_string()));

        assert!(matches!(listener.try_recv(), Err(TryRecvError::Empty)));
        assert!(!schedule.chunk_map[&pos].refused);
    }
    #[test]
    fn retained_stage_satisfies_refused_dependency() {
        let mut schedule = test_schedule();
        let pos = ChunkPos::new(0, 0);
        let neighbor = ChunkPos::new(1, 0);

        schedule.chunk_map.insert(
            neighbor,
            ChunkHolder {
                current_stage: StagedChunkEnum::Biomes,
                refused: true,
                ..Default::default()
            },
        );

        assert_eq!(
            schedule.refused_dependency(pos, StagedChunkEnum::Surface),
            None
        );
        assert_eq!(
            schedule.refused_dependency(pos, StagedChunkEnum::Features),
            Some(neighbor)
        );
    }
}
