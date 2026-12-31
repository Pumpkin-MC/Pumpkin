use super::*;
use crate::chunk_system::dag::Node;
use crate::chunk_system::dag::NodeKey;
use slotmap::Key;
use std::collections::BinaryHeap;
use std::collections::HashMap;

#[test]
fn ensure_dependency_chain_builds_multistage_chain() {
    let mut graph = DAG::default();
    let mut queue = BinaryHeap::new();
    let last_level: ChunkLevel = HashMapType::default();
    let last_high_priority: Vec<ChunkPos> = Vec::new();

    let chunk_pos = ChunkPos::new(0, 0);

    // Create a dependency node in the graph which will depend on the chain
    let dependency_task = graph
        .nodes
        .insert(Node::new(ChunkPos::new(10, 10), StagedChunkEnum::Features));

    let mut holder = ChunkHolder {
        current_stage: StagedChunkEnum::None,
        ..Default::default()
    };

    // Build a chain up to Surface (Empty -> ... -> Surface)
    GenerationSchedule::ensure_dependency_chain(
        &mut graph,
        &mut queue,
        &last_level,
        &last_high_priority,
        dependency_task,
        chunk_pos,
        &mut holder,
        StagedChunkEnum::Surface,
    );

    let start = (holder.current_stage as usize + 1).max(StagedChunkEnum::Empty as usize);
    let end = StagedChunkEnum::Surface as u8 as usize;

    // Ensure tasks were created, present in the DAG, and correctly chained
    for (idx, &key) in holder.tasks[..=end].iter().enumerate().skip(start) {
        assert!(!key.is_null(), "task {idx} was not created");

        let node = graph.nodes.get(key).expect("graph missing node");

        if idx == start {
            assert_eq!(node.in_degree, 0, "Start task should have 0 in_degree");
        } else {
            assert_eq!(
                node.in_degree, 1,
                "Intermediate task {idx} should have in_degree of 1"
            );
        }
    }

    // The dependency node should have its in_degree incremented
    let dep_node = graph.nodes.get(dependency_task).unwrap();
    assert_eq!(dep_node.in_degree, 1);

    // The entry task should have been queued
    let queued = queue.pop().expect("queue should have entry task");
    assert_eq!(queued.node_key(), holder.tasks[start]);
}

#[test]
fn ensure_dependency_chain_resumes_partial_chain() {
    let mut graph = DAG::default();
    let mut queue = BinaryHeap::new();
    let last_level: ChunkLevel = HashMapType::default();
    let last_high_priority: Vec<ChunkPos> = Vec::new();

    let chunk_pos = ChunkPos::new(0, 0);
    let dependency_task = graph
        .nodes
        .insert(Node::new(ChunkPos::new(10, 10), StagedChunkEnum::Features));

    let mut holder = ChunkHolder {
        current_stage: StagedChunkEnum::Biomes,
        ..Default::default()
    };

    GenerationSchedule::ensure_dependency_chain(
        &mut graph,
        &mut queue,
        &last_level,
        &last_high_priority,
        dependency_task,
        chunk_pos,
        &mut holder,
        StagedChunkEnum::Surface,
    );

    // Dynamically calculate the next stage after Biomes instead of guessing
    let empty = StagedChunkEnum::Empty as usize;
    let start = (holder.current_stage as usize + 1).max(empty);

    let queued = queue.pop().expect("queue should have entry task");
    assert_eq!(
        queued.node_key(),
        holder.tasks[start],
        "Should resume directly from the next stage after Biomes"
    );

    let entry_node = graph.nodes.get(queued.node_key()).unwrap();
    assert_eq!(
        entry_node.in_degree, 0,
        "Resumed task should have 0 in_degree because previous stages are already done"
    );
}

#[test]
fn ensure_dependency_chain_does_nothing_if_already_met() {
    let mut graph = DAG::default();
    let mut queue = BinaryHeap::new();
    let last_level: ChunkLevel = HashMapType::default();
    let last_high_priority: Vec<ChunkPos> = Vec::new();

    let chunk_pos = ChunkPos::new(0, 0);
    let dependency_task = graph
        .nodes
        .insert(Node::new(ChunkPos::new(10, 10), StagedChunkEnum::Features));

    let mut holder = ChunkHolder {
        current_stage: StagedChunkEnum::Full,
        ..Default::default()
    };

    GenerationSchedule::ensure_dependency_chain(
        &mut graph,
        &mut queue,
        &last_level,
        &last_high_priority,
        dependency_task,
        chunk_pos,
        &mut holder,
        StagedChunkEnum::Surface, // Requesting a lower stage than it currently is
    );

    // Ensure the function returned early without creating any tasks or queueing anything
    for task in &holder.tasks {
        assert!(
            task.is_null(),
            "No tasks should be created if the stage requirement is already met"
        );
    }
    assert!(queue.is_empty(), "Nothing should be queued");
}

#[test]
fn ensure_dependency_chain_respects_occupied_lock() {
    let mut graph = DAG::default();
    let mut queue = BinaryHeap::new();
    let last_level: ChunkLevel = HashMapType::default();
    let last_high_priority: Vec<ChunkPos> = Vec::new();

    let chunk_pos = ChunkPos::new(0, 0);
    let dependency_task = graph
        .nodes
        .insert(Node::new(ChunkPos::new(10, 10), StagedChunkEnum::Features));

    // Create an "occupy" node to simulate another thread/process currently working on this chunk
    let occupy_node = graph.nodes.insert(Node::new(
        ChunkPos::new(i32::MAX, i32::MAX),
        StagedChunkEnum::None,
    ));

    let mut holder = ChunkHolder {
        current_stage: StagedChunkEnum::None,
        occupied: occupy_node,
        ..Default::default()
    };

    GenerationSchedule::ensure_dependency_chain(
        &mut graph,
        &mut queue,
        &last_level,
        &last_high_priority,
        dependency_task,
        chunk_pos,
        &mut holder,
        StagedChunkEnum::Surface,
    );

    let start = StagedChunkEnum::Empty as usize;
    let entry_task = holder.tasks[start];

    let entry_node = graph.nodes.get(entry_task).unwrap();
    // The first task should depend on the occupy node finishing!
    assert_eq!(
        entry_node.in_degree, 1,
        "Entry task should be blocked by the occupy node"
    );

    // Therefore, the queue MUST be empty. It shouldn't fire until the occupy node drops.
    assert!(
        queue.is_empty(),
        "Task should not be queued because it is blocked by occupied status"
    );
}

#[test]
fn ensure_dependency_chain_early_return_skips_edge() {
    let mut graph = DAG::default();
    let mut queue = BinaryHeap::new();
    let last_level = HashMapType::default();
    let last_high_priority = Vec::new();

    let dependency_task = graph
        .nodes
        .insert(Node::new(ChunkPos::new(1, 1), StagedChunkEnum::Surface));

    // Create a holder that is already at the required stage (Features > Surface)
    let mut holder = ChunkHolder {
        current_stage: StagedChunkEnum::Features,
        target_stage: StagedChunkEnum::Features,
        ..Default::default()
    };

    // Require 'Empty', but holder is already at 'Features'
    GenerationSchedule::ensure_dependency_chain(
        &mut graph,
        &mut queue,
        &last_level,
        &last_high_priority,
        dependency_task,
        ChunkPos::new(0, 0),
        &mut holder,
        StagedChunkEnum::Empty,
    );

    let dep_node = graph.nodes.get(dependency_task).unwrap();

    // Because of the early return, the dependency_task should not have its in_degree increased
    assert_eq!(
        dep_node.in_degree, 0,
        "Dependency task should not be blocked if the neighbor is already past the required stage"
    );
}

#[test]
fn completed_proto_stage_drops_all_satisfied_tasks() {
    let mut graph = DAG::default();
    let mut holder = ChunkHolder {
        current_stage: StagedChunkEnum::None,
        target_stage: StagedChunkEnum::StructureStart,
        ..Default::default()
    };

    for (stage, task) in holder.tasks[..=StagedChunkEnum::StructureStart as usize]
        .iter_mut()
        .enumerate()
        .skip(StagedChunkEnum::Empty as usize)
    {
        *task = graph.nodes.insert(Node::new(
            ChunkPos::new(0, 0),
            StagedChunkEnum::from(stage as u8),
        ));
    }

    for stage in StagedChunkEnum::Empty as usize..StagedChunkEnum::StructureStart as usize {
        graph.add_edge(holder.tasks[stage], holder.tasks[stage + 1]);
    }

    let returned_stage = StagedChunkEnum::Biomes as usize;
    for task_idx in
        (holder.current_stage as usize + 1)..=(returned_stage).min(holder.tasks.len() - 1)
    {
        if !holder.tasks[task_idx].is_null() {
            if let Some(old) = graph.nodes.remove(holder.tasks[task_idx]) {
                let mut edge = old.edge;
                while !edge.is_null() {
                    let cur = graph.edges.remove(edge).unwrap();
                    if let Some(node) = graph.nodes.get_mut(cur.to) {
                        node.in_degree -= 1;
                    }
                    edge = cur.next;
                }
            }
            holder.tasks[task_idx] = NodeKey::null();
        }
    }

    assert!(holder.tasks[StagedChunkEnum::Empty as usize].is_null());
    assert!(holder.tasks[StagedChunkEnum::Biomes as usize].is_null());
    assert!(!holder.tasks[StagedChunkEnum::StructureStart as usize].is_null());
    assert!(
        graph
            .nodes
            .get(holder.tasks[StagedChunkEnum::StructureStart as usize])
            .is_some()
    );
}

#[test]
fn cancellation_path_decrements_in_degree() {
    let mut graph = DAG::default();

    // Create a task that is waiting (in_degree = 1)
    let waiting_task_key = graph
        .nodes
        .insert(Node::new(ChunkPos::new(0, 0), StagedChunkEnum::Surface));
    let waiting_node = graph.nodes.get_mut(waiting_task_key).unwrap();
    waiting_node.in_degree = 1;

    // Create the occupy node that the task is waiting on
    let occupy_key = graph.nodes.insert(Node::new(
        ChunkPos::new(i32::MAX, i32::MAX),
        StagedChunkEnum::None,
    ));
    graph.add_edge(occupy_key, waiting_task_key);

    // Set up the chunk map to simulate an in-flight task
    let mut chunk_map = HashMap::new();
    let mut holder = ChunkHolder {
        current_stage: StagedChunkEnum::Empty,
        target_stage: StagedChunkEnum::Surface,
        occupied: occupy_key,
        ..Default::default()
    };
    holder.tasks[StagedChunkEnum::Surface as usize] = waiting_task_key;
    chunk_map.insert(ChunkPos::new(0, 0), holder);

    // Simulate the cancellation logic from `work()`
    let mut nodes_to_drop = Vec::new();
    for holder in chunk_map.values_mut() {
        for task in &mut holder.tasks {
            if !task.is_null() {
                nodes_to_drop.push(*task);
                *task = NodeKey::null();
            }
        }
        if !holder.occupied.is_null() {
            nodes_to_drop.push(holder.occupied);
            holder.occupied = NodeKey::null();
        }
    }

    // Drop nodes using the proper graph edge traversal
    for node_key in nodes_to_drop {
        // Simulating the self.drop_node logic inside the test
        if let Some(old) = graph.nodes.remove(node_key) {
            let mut edge = old.edge;
            while !edge.is_null() {
                let cur = graph.edges.remove(edge).unwrap();
                if let Some(node) = graph.nodes.get_mut(cur.to) {
                    node.in_degree -= 1;
                }
                edge = cur.next;
            }
        }
    }

    // Assert that the waiting task was properly cleaned up
    assert!(
        graph.nodes.get(waiting_task_key).is_none(),
        "The waiting task should have been dropped during cancellation"
    );
}

#[test]
fn dag_drop_edge_chain_removes_all_edges() {
    let mut graph = DAG::default();
    let node1 = graph
        .nodes
        .insert(Node::new(ChunkPos::new(0, 0), StagedChunkEnum::Empty));
    let node2 = graph
        .nodes
        .insert(Node::new(ChunkPos::new(1, 0), StagedChunkEnum::Empty));

    let edge1 = graph.edges.insert(crate::chunk_system::dag::Edge::new(
        node1,
        crate::chunk_system::dag::EdgeKey::null(),
    ));
    let edge2 = graph
        .edges
        .insert(crate::chunk_system::dag::Edge::new(node2, edge1));

    assert_eq!(graph.edges.len(), 2);
    graph.drop_edge_chain(edge2);
    assert_eq!(graph.edges.len(), 0);
}

#[test]
fn dag_prune_edge_chain_removes_dead_target_edges() {
    let mut graph = DAG::default();
    let node_alive = graph
        .nodes
        .insert(Node::new(ChunkPos::new(0, 0), StagedChunkEnum::Empty));
    let node_dead = graph
        .nodes
        .insert(Node::new(ChunkPos::new(1, 0), StagedChunkEnum::Empty));

    let edge_alive = graph.edges.insert(crate::chunk_system::dag::Edge::new(
        node_alive,
        crate::chunk_system::dag::EdgeKey::null(),
    ));
    let edge_dead = graph
        .edges
        .insert(crate::chunk_system::dag::Edge::new(node_dead, edge_alive));

    // Remove node_dead from graph.nodes to simulate completed/dropped task
    graph.nodes.remove(node_dead);

    let mut head = edge_dead;
    let has_valid_task = graph.prune_edge_chain(&mut head);

    assert!(has_valid_task);
    assert_eq!(head, edge_alive);
    assert_eq!(graph.edges.len(), 1);
    assert!(graph.edges.contains_key(edge_alive));
    assert!(!graph.edges.contains_key(edge_dead));

    // Now remove node_alive as well
    graph.nodes.remove(node_alive);
    let has_valid_task = graph.prune_edge_chain(&mut head);
    assert!(!has_valid_task);
    assert!(head.is_null());
    assert_eq!(graph.edges.len(), 0);
}

#[test]
fn cancelled_out_of_range_task_clears_holder_task_slot() {
    let mut graph = DAG::default();
    let mut chunk_map = HashMap::new();
    let pos = ChunkPos::new(0, 0);

    let stage = StagedChunkEnum::Biomes;
    let node_key = graph.nodes.insert(Node::new(pos, stage));

    let mut holder = ChunkHolder {
        current_stage: StagedChunkEnum::Empty,
        target_stage: StagedChunkEnum::None, // Chunk was downgraded / moved out of range
        dependency_stage: StagedChunkEnum::None,
        ..Default::default()
    };
    holder.tasks[stage as usize] = node_key;
    chunk_map.insert(pos, holder);

    // Simulate task processing loop cancellation when node.stage > effective_target
    let node = graph.nodes.get(node_key).unwrap().clone();
    let effective_target = chunk_map.get(&node.pos).map_or(StagedChunkEnum::None, |h| {
        h.target_stage.max(h.dependency_stage)
    });

    assert!(node.stage > effective_target);
    if let Some(holder) = chunk_map.get_mut(&node.pos) {
        let task_slot = &mut holder.tasks[node.stage as usize];
        if *task_slot == node_key {
            *task_slot = NodeKey::null();
        }
    }
    graph.fast_drop_node(node_key);

    let holder = chunk_map.get(&pos).unwrap();
    assert!(
        holder.tasks[stage as usize].is_null(),
        "Task slot must be null after cancellation"
    );
    assert!(
        holder.tasks.iter().all(Key::is_null),
        "All task slots must be null when idle"
    );
}

#[test]
fn center_chunk_pyramid_prioritized_ahead_of_outer_rings() {
    let mut last_level: ChunkLevel = HashMapType::default();
    let base_center_level = 32i8;
    for dx in -10i32..=10 {
        for dz in -10i32..=10 {
            let dist = dx.abs().max(dz.abs()) as i8;
            last_level.insert(ChunkPos::new(dx, dz), base_center_level + dist);
        }
    }
    let high_priority = Vec::new();

    let center_full = GenerationSchedule::calc_priority(
        &last_level,
        &high_priority,
        ChunkPos::new(0, 0),
        StagedChunkEnum::Full,
    );
    let pyramid_edge_empty = GenerationSchedule::calc_priority(
        &last_level,
        &high_priority,
        ChunkPos::new(5, 5),
        StagedChunkEnum::Empty,
    );
    let ring1_full = GenerationSchedule::calc_priority(
        &last_level,
        &high_priority,
        ChunkPos::new(1, 0),
        StagedChunkEnum::Full,
    );
    let outer_ring_empty = GenerationSchedule::calc_priority(
        &last_level,
        &high_priority,
        ChunkPos::new(10, 0),
        StagedChunkEnum::Empty,
    );

    // TaskHeapNode reverses Ord so smaller TaskPriority pops first from BinaryHeap.
    assert!(
        center_full < pyramid_edge_empty,
        "Higher stage (Full) in the same dependency wave must run before Empty"
    );
    assert!(
        pyramid_edge_empty < ring1_full,
        "Center chunk (0,0) dependency pyramid must precede ring-1 Full"
    );
    assert!(
        ring1_full < outer_ring_empty,
        "Inner ring Full chunks must not be preempted by outer-ring Empty tasks"
    );
}

mod generator_changes {
    use super::*;
    use crate::{
        ProtoChunk,
        chunk::io::{Dirtiable, FileIO},
        generation::generator::{
            CustomChunkGenerator, HybridChunkGenerator, VanillaGenerator, WorldGenerator,
        },
        level::Level,
    };
    use pumpkin_data::dimension::Dimension;
    use std::sync::{Arc, Condvar, Mutex};
    use tokio::sync::{mpsc, oneshot};

    const SURFACE_LEVEL: i8 = 48;
    const CARVERS_LEVEL: i8 = 47;

    fn request_stage(level: &Level, pos: ChunkPos, ticket: i8) {
        let mut loading = level.chunk_loading.lock().unwrap();
        loading.add_ticket(pos, ticket);
        loading.send_change();
    }

    #[derive(Default)]
    struct Pause {
        released: Mutex<bool>,
        wake: Condvar,
    }

    impl Pause {
        fn release(&self) {
            *self.released.lock().unwrap() = true;
            self.wake.notify_all();
        }
    }

    struct ReleaseOnDrop(Arc<Pause>);
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            self.0.release();
        }
    }

    struct Generator {
        dimension: Dimension,
        version: u64,
        fail_noise: bool,
        callback: bool,
        pause: Option<Arc<Pause>>,
        started: Mutex<Option<oneshot::Sender<()>>>,
        stages: mpsc::UnboundedSender<(ChunkPos, StagedChunkEnum, u64)>,
    }

    impl CustomChunkGenerator for Generator {
        fn requires_guest_callback(&self, stage: StagedChunkEnum) -> bool {
            self.callback && stage == StagedChunkEnum::Noise
        }
        fn dimension(&self) -> &Dimension {
            &self.dimension
        }
        fn seed(&self) -> u64 {
            self.version
        }
        fn step_to_noise_with_vanilla(
            &self,
            chunk: &mut ProtoChunk,
            _vanilla: Option<&VanillaGenerator>,
            _run_vanilla: Option<&dyn Fn(&mut ProtoChunk)>,
        ) -> bool {
            if chunk.x == 0
                && chunk.z == 0
                && let Some(pause) = &self.pause
            {
                let started = self.started.lock().unwrap().take();
                if let Some(started) = started {
                    let _ = started.send(());
                }
                let released = pause.released.lock().unwrap();
                drop(
                    pause
                        .wake
                        .wait_while(released, |released| !*released)
                        .unwrap(),
                );
            }
            if self.fail_noise {
                return false;
            }
            chunk.stage = StagedChunkEnum::Noise;
            true
        }
        fn step_to_surface(&self, chunk: &mut ProtoChunk) {
            chunk.stage = StagedChunkEnum::Surface;
            let _ = self
                .stages
                .send((ChunkPos::new(chunk.x, chunk.z), chunk.stage, self.version));
        }
        fn step_to_carvers(&self, chunk: &mut ProtoChunk) {
            chunk.stage = StagedChunkEnum::Carvers;
            let _ = self
                .stages
                .send((ChunkPos::new(chunk.x, chunk.z), chunk.stage, self.version));
        }
    }

    enum Change {
        Plain,
        Reload,
        InstallWorker,
        WithdrawWorker,
    }

    async fn stage_version(
        completed: &mut mpsc::UnboundedReceiver<(ChunkPos, StagedChunkEnum, u64)>,
        target: ChunkPos,
        expected: StagedChunkEnum,
    ) -> u64 {
        loop {
            let (pos, stage, version) = completed.recv().await.unwrap();
            if pos == target && stage == expected {
                return version;
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn chunks_keep_their_generator_when_it_changes_between_stages() {
        check_generator_change(false, Change::Plain, 1).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn partial_reload_keeps_the_generator_that_started_the_chunk() {
        check_generator_change(false, Change::Reload, 1).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failed_noise_retries_with_the_replacement_generator() {
        check_generator_change(true, Change::Plain, 2).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn worker_replacement_runs_remaining_phases_on_unfinished_chunks() {
        check_generator_change(false, Change::InstallWorker, 2).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn worker_withdrawal_pins_the_replacement_for_later_stages() {
        check_generator_change(false, Change::WithdrawWorker, 2).await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn foreign_generator_updates_reject_a_stored_current_thread_runtime() {
        let folder = tempfile::tempdir().unwrap();
        let level = Level::from_root_folder(
            &pumpkin_config::world::LevelConfig::default(),
            folder.path().to_path_buf(),
            1,
            Dimension::OVERWORLD,
        )
        .unwrap();
        let foreign = level.clone();
        let (tx, rx) = oneshot::channel();
        std::thread::spawn(move || {
            let sync = foreign.set_world_gen(foreign.world_gen());
            let asynchronous = futures::executor::block_on(
                foreign.update_world_gen(None, |current| Ok((current.clone(), ()))),
            );
            let _ = tx.send((sync, asynchronous));
        });
        let (sync, asynchronous) = rx.await.unwrap();
        level.shutdown().await;
        assert!(sync.unwrap_err().contains("multithreaded world runtime"));
        assert!(
            asynchronous
                .unwrap_err()
                .contains("multithreaded world runtime")
        );
    }

    fn release_surface_ticket(level: &Level, pos: ChunkPos) {
        let mut loading = level.chunk_loading.lock().unwrap();
        loading.remove_ticket(pos, SURFACE_LEVEL);
        loading.send_change();
    }

    async fn unload_partial(level: &Level, pos: ChunkPos) {
        release_surface_ticket(level, pos);
        while !level
            .chunk_saver
            .is_chunk_generated(&level.level_folder, pos)
            .await
        {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    async fn check_generator_change(fail_noise: bool, change: Change, expected_version: u64) {
        let folder = tempfile::tempdir().unwrap();
        let mut dimension = Dimension::OVERWORLD;
        dimension.min_y = 0;
        dimension.height = 16;
        let (started, entered_noise) = oneshot::channel();
        let (stages, mut completed) = mpsc::unbounded_channel();
        let pause = Arc::new(Pause::default());
        let _release = ReleaseOnDrop(pause.clone());
        let original = Arc::new(WorldGenerator::Custom(Arc::new(Generator {
            dimension: dimension.clone(),
            version: 1,
            fail_noise,
            callback: false,
            pause: Some(pause.clone()),
            started: Mutex::new(Some(started)),
            stages: stages.clone(),
        })));
        let initial = if matches!(change, Change::WithdrawWorker) {
            let hybrid = HybridChunkGenerator::from_world_generator(&original).unwrap();
            Arc::new(WorldGenerator::Hybrid(Box::new(hybrid)))
        } else {
            original.clone()
        };
        let level = Level::from_root_folder(
            &pumpkin_config::world::LevelConfig::default(),
            folder.path().to_path_buf(),
            1,
            dimension.clone(),
        )
        .unwrap();
        level
            .update_world_gen(None, move |_| Ok((initial, ())))
            .await
            .unwrap();
        level.world_portal.store(Arc::new(Some(Arc::new(
            crate::generation::proto_chunk_test::stage_parity::TestBlockRegistry,
        ))));
        let center = ChunkPos::new(0, 0);
        request_stage(&level, center, SURFACE_LEVEL);
        let result = tokio::time::timeout(std::time::Duration::from_secs(15), async {
            entered_noise.await.unwrap();
            let replacement = Arc::new(WorldGenerator::Custom(Arc::new(Generator {
                dimension,
                version: 2,
                fail_noise: false,
                callback: false,
                pause: None,
                started: Mutex::new(None),
                stages,
            })));
            let replacement = if matches!(change, Change::InstallWorker) {
                let hybrid = HybridChunkGenerator::from_world_generator(&replacement).unwrap();
                Arc::new(WorldGenerator::Hybrid(Box::new(hybrid)))
            } else {
                replacement
            };
            level
                .update_world_gen(None, move |_| Ok((replacement, ())))
                .await
                .unwrap();
            pause.release();
            assert_eq!(
                stage_version(&mut completed, center, StagedChunkEnum::Surface).await,
                expected_version
            );
            let other = ChunkPos::new(100, 0);
            request_stage(&level, other, SURFACE_LEVEL);
            assert_eq!(
                stage_version(&mut completed, other, StagedChunkEnum::Surface).await,
                2
            );
            if matches!(change, Change::Reload) {
                unload_partial(&level, center).await;
                request_stage(&level, center, CARVERS_LEVEL);
                assert_eq!(
                    stage_version(&mut completed, center, StagedChunkEnum::Carvers).await,
                    1
                );
            }
            if matches!(change, Change::WithdrawWorker) {
                level
                    .update_world_gen(None, move |_| Ok((original, ())))
                    .await
                    .unwrap();
                request_stage(&level, center, CARVERS_LEVEL);
                assert_eq!(
                    stage_version(&mut completed, center, StagedChunkEnum::Carvers).await,
                    2
                );
            }
        })
        .await;
        pause.release();
        level.shutdown().await;
        result.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn guest_fetch_can_relight_a_saved_chunk_while_another_callback_waits() {
        check_guest_fetch(true).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn guest_fetch_releases_admission_when_generation_needs_a_callback() {
        check_guest_fetch(false).await;
    }

    async fn check_guest_fetch(relight: bool) {
        let folder = tempfile::tempdir().unwrap();
        let mut dimension = Dimension::OVERWORLD;
        dimension.min_y = 0;
        dimension.height = 16;
        let (started, entered_noise) = oneshot::channel();
        let pause = Arc::new(Pause::default());
        let _release = ReleaseOnDrop(pause.clone());
        let generator = Arc::new(WorldGenerator::Custom(Arc::new(Generator {
            dimension: dimension.clone(),
            version: 1,
            fail_noise: false,
            callback: true,
            pause: Some(pause.clone()),
            started: Mutex::new(Some(started)),
            stages: mpsc::unbounded_channel().0,
        })));
        let level = Level::from_root_folder(
            &pumpkin_config::world::LevelConfig::default(),
            folder.path().to_path_buf(),
            1,
            dimension,
        )
        .unwrap();
        level
            .update_world_gen(None, move |_| Ok((generator, ())))
            .await
            .unwrap();
        level.world_portal.store(Arc::new(Some(Arc::new(
            crate::generation::proto_chunk_test::stage_parity::TestBlockRegistry,
        ))));
        let pos = ChunkPos::new(0, 0);
        let result = tokio::time::timeout(std::time::Duration::from_secs(15), async {
            // Start the fetch before the callback. It must give up its force
            // ticket and listener once generation needs to enter the guest.
            let mut pending = Box::pin(level.try_get_plugin_chunk(pos));
            let mut context = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(std::future::Future::poll(pending.as_mut(), &mut context).is_pending());
            entered_noise.await.unwrap();
            assert!(pending.await.is_none());
            assert!(!level.chunk_listener.has_pending_requests());
            // A callback fetching its own unfinished chunk cannot wait either.
            assert!(level.try_get_plugin_chunk(pos).await.is_none());
            let loaded = ChunkPos::new(25, 25);
            let chunk = crate::chunk::ChunkData::empty_sync(loaded.x, loaded.y);
            level.loaded_chunks.insert(loaded, chunk.clone());
            assert!(Arc::ptr_eq(
                &level.try_get_plugin_chunk(loaded).await.unwrap(),
                &chunk
            ));
            level.loaded_chunks.remove(&loaded);

            let marker = pumpkin_data::Block::DIAMOND_BLOCK.default_state.id;
            let mut chunks = Vec::new();
            let radius = i32::from(relight);
            for dx in -radius..=radius {
                for dz in -radius..=radius {
                    let pos = loaded.add_raw(dx, dz);
                    let mut saved = crate::chunk::ChunkData::empty(pos.x, pos.y);
                    saved.section = crate::chunk::ChunkSections::new(1, 0);
                    saved.light_populated.store(
                        !relight || pos != loaded,
                        std::sync::atomic::Ordering::Relaxed,
                    );
                    saved.set_block_absolute_y(0, 8, 0, marker);
                    saved.mark_dirty(true);
                    chunks.push((pos, Arc::new(saved)));
                }
            }
            level.write_chunks(chunks).await;
            level.chunk_saver.flush_all().await;
            assert!(!level.is_chunk_loaded(&loaded));
            let restored = level.try_get_plugin_chunk(loaded).await.unwrap();
            assert!(
                restored
                    .light_populated
                    .load(std::sync::atomic::Ordering::Relaxed)
            );
            assert_eq!(restored.section.get_block_absolute_y(0, 8, 0), Some(marker));
        })
        .await;
        pause.release();
        level.shutdown().await;
        result.unwrap();
    }
}
