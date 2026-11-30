use crate::{net::ClientPlatform, server::Server, world::World};
use crossbeam::queue::ArrayQueue;
use metrics::{
    Counter, Gauge, Histogram, counter, describe_counter, describe_gauge, describe_histogram,
    gauge, histogram,
};
use std::{
    cell::Cell,
    collections::HashMap,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::{Duration, Instant},
};

const SAMPLE_CAPACITY: usize = 32_768;
const MAX_WORLD_SERIES: usize = 32;

macro_rules! stages {
    ($name:ident, $($stage:ident => $label:literal),+ $(,)?) => {
        #[derive(Clone, Copy)]
        pub enum $name { $($stage),+ }
        impl $name {
            const LABELS: &[&str] = &[$($label),+];
        }
    };
}

stages!(Stage,
    EntityTracking => "entity_tracking",
    EntityAi => "entity_ai",
    Pathfinding => "pathfinding",
    Physics => "physics",
    EntityCollision => "entity_collision",
    MobSpawning => "mob_spawning",
    EntitySerialization => "entity_serialization",
    Island => "entity_island",
    PlayerJoin => "player_join",
    InitialChunk => "initial_chunk",
    Movement => "movement",
    Interaction => "interaction",
    BlockPlacement => "block_placement",
    BlockBreaking => "block_breaking",
    Combat => "combat",
    Inventory => "inventory",
    Teleport => "teleport",
    PlayerTracking => "player_tracking",
    PluginHandler => "plugin_handler",
    PluginDispatch => "plugin_dispatch",
    PluginInitialization => "plugin_initialization",
    PluginExecution => "plugin_execution",
    WasmExecution => "wasm_execution",
    Command => "command",
);

const HOT_SAMPLE_PERIOD: u8 = 16;
thread_local! {
    static STAGE_SAMPLE_SEQUENCE: [Cell<u8>; Stage::LABELS.len()] =
        const { [const { Cell::new(0) }; Stage::LABELS.len()] };
}

enum Sample {
    Duration(Stage, Duration),
    IslandSize(usize),
    PathQueue(usize),
}

pub struct Activity {
    samples: ArrayQueue<Sample>,
    started_at: Instant,
    durations: Vec<Histogram>,
    island_size: Histogram,
    path_queue: Histogram,
    dropped: Counter,
    pub(crate) spawned: Counter,
    pub(crate) despawned: Counter,
    pub(crate) commands: Counter,
    pub(crate) command_failures: Counter,
    pub(crate) plugin_calls: Counter,
    pub(crate) plugin_errors: Counter,
    pub(crate) native_api_calls: Counter,
    pub(crate) wasm_api_calls: Counter,
    players_peak: AtomicUsize,
    player_peak_gauge: Gauge,
}

impl Activity {
    pub(super) fn register() -> Self {
        describe_histogram!(
            "pumpkin_activity_duration_seconds",
            "Elapsed time of entity, player, plugin and command operations."
        );
        describe_histogram!(
            "pumpkin_entity_island_size",
            "Entities in a processed parallel entity island."
        );
        describe_histogram!(
            "pumpkin_pathfinding_open_set_size",
            "Peak number of candidate nodes queued per measured synchronous path search."
        );
        describe_counter!(
            "pumpkin_activity_samples_dropped_total",
            "Observations dropped from the bounded activity queue."
        );
        describe_counter!(
            "pumpkin_entities_spawned_total",
            "New non-player entities inserted by the world spawn routines, excluding chunk loads."
        );
        describe_counter!(
            "pumpkin_entities_despawned_total",
            "Live non-player entities removed by the world, excluding chunk unloads."
        );
        describe_counter!(
            "pumpkin_commands_total",
            "Command dispatches processed by the server."
        );
        describe_counter!(
            "pumpkin_command_failures_total",
            "Command dispatches that reported failure."
        );
        describe_counter!(
            "pumpkin_plugin_calls_total",
            "Completed plugin lifecycle, IPC and Wasm event calls with explicit outcomes."
        );
        describe_counter!(
            "pumpkin_plugin_errors_total",
            "Failed plugin lifecycle, IPC and Wasm event calls."
        );
        describe_counter!(
            "pumpkin_plugin_api_calls_total",
            "Plugin API calls observed at a host API boundary."
        );
        describe_gauge!(
            "pumpkin_players_peak",
            "Highest observed concurrently admitted network players since startup."
        );
        Self {
            samples: ArrayQueue::new(SAMPLE_CAPACITY),
            started_at: Instant::now(),
            durations: Stage::LABELS
                .iter()
                .map(|&stage| histogram!("pumpkin_activity_duration_seconds", "stage" => stage))
                .collect(),
            island_size: histogram!("pumpkin_entity_island_size"),
            path_queue: histogram!("pumpkin_pathfinding_open_set_size"),
            dropped: counter!("pumpkin_activity_samples_dropped_total"),
            spawned: counter!("pumpkin_entities_spawned_total"),
            despawned: counter!("pumpkin_entities_despawned_total"),
            commands: counter!("pumpkin_commands_total"),
            command_failures: counter!("pumpkin_command_failures_total"),
            plugin_calls: counter!("pumpkin_plugin_calls_total"),
            plugin_errors: counter!("pumpkin_plugin_errors_total"),
            native_api_calls: counter!("pumpkin_plugin_api_calls_total", "interface" => "native_context"),
            wasm_api_calls: counter!("pumpkin_plugin_api_calls_total", "interface" => "wasm_host"),
            players_peak: AtomicUsize::new(0),
            player_peak_gauge: gauge!("pumpkin_players_peak"),
        }
    }

    pub(crate) fn timestamp(&self) -> u64 {
        (self.started_at.elapsed().as_nanos() as u64).saturating_add(1)
    }

    pub(crate) fn timer(&self, stage: Stage) -> Timer<'_> {
        Timer {
            activity: self,
            stage,
            start: Instant::now(),
            include_plugin_execution: false,
        }
    }

    pub(crate) fn sampled_timer(&self, stage: Stage) -> Option<Timer<'_>> {
        let sampled = STAGE_SAMPLE_SEQUENCE.with(|sequence| {
            let counter = &sequence[stage as usize];
            let count = counter.get();
            counter.set(count.wrapping_add(1));
            count.is_multiple_of(HOT_SAMPLE_PERIOD)
        });
        sampled.then(|| self.timer(stage))
    }

    pub(crate) fn record(&self, stage: Stage, elapsed: Duration) {
        self.push(Sample::Duration(stage, elapsed));
    }

    pub(crate) fn island_size(&self, size: usize) {
        self.push(Sample::IslandSize(size));
    }

    pub(crate) fn path_queue(&self, size: usize) {
        self.push(Sample::PathQueue(size));
    }

    pub(crate) fn observe_players(&self, players: usize) {
        self.players_peak.fetch_max(players, Relaxed);
    }

    pub(crate) fn plugin_timer(&self, stage: Stage) -> Timer<'_> {
        let mut timer = self.timer(stage);
        timer.include_plugin_execution = true;
        timer
    }

    pub(crate) fn plugin_result(&self, failed: bool) {
        self.plugin_calls.increment(1);
        if failed {
            self.plugin_errors.increment(1);
        }
    }

    fn push(&self, sample: Sample) {
        if self.samples.push(sample).is_err() {
            self.dropped.increment(1);
        }
    }

    pub(super) fn collect(&self) {
        self.player_peak_gauge
            .set(self.players_peak.load(Relaxed) as f64);
        for _ in 0..self.samples.len() {
            match self.samples.pop() {
                Some(Sample::Duration(stage, elapsed)) => {
                    self.durations[stage as usize].record(elapsed);
                }
                Some(Sample::IslandSize(size)) => self.island_size.record(size as f64),
                Some(Sample::PathQueue(size)) => self.path_queue.record(size as f64),
                None => break,
            }
        }
    }
}

pub struct Timer<'a> {
    activity: &'a Activity,
    stage: Stage,
    start: Instant,
    include_plugin_execution: bool,
}

impl Drop for Timer<'_> {
    fn drop(&mut self) {
        let elapsed = self.start.elapsed();
        self.activity.record(self.stage, elapsed);
        if self.include_plugin_execution {
            self.activity.record(Stage::PluginExecution, elapsed);
        }
    }
}

pub(super) struct Population {
    entity_types: HashMap<&'static str, Gauge>,
    worlds: HashMap<uuid::Uuid, Gauge>,
    other_worlds: Gauge,
    entities: Gauge,
    active_entities: Gauge,
    block_entities: Gauge,
    islands: Gauge,
    plugins: Gauge,
    encoded_chunks: Gauge,
}

impl Population {
    pub(super) fn register() -> Self {
        describe_gauge!("pumpkin_entities", "Loaded non-player entities.");
        describe_gauge!(
            "pumpkin_active_entities",
            "Non-player entities selected to tick in each latest world tick."
        );
        describe_gauge!(
            "pumpkin_entities_by_type",
            "Loaded non-player entities by vanilla entity type."
        );
        describe_gauge!("pumpkin_block_entities", "Loaded block entities.");
        describe_gauge!(
            "pumpkin_entity_islands",
            "Parallel islands used in the latest tick of each world."
        );
        describe_gauge!(
            "pumpkin_players_by_world",
            "Connected network players by world."
        );
        describe_gauge!(
            "pumpkin_plugins_loaded",
            "Plugins registered as loaded across plugin loaders."
        );
        Self {
            entity_types: HashMap::new(),
            worlds: HashMap::new(),
            other_worlds: gauge!("pumpkin_players_by_world", "world" => "other", "dimension" => ""),
            entities: gauge!("pumpkin_entities"),
            active_entities: gauge!("pumpkin_active_entities"),
            block_entities: gauge!("pumpkin_block_entities"),
            islands: gauge!("pumpkin_entity_islands"),
            plugins: gauge!("pumpkin_plugins_loaded"),
            encoded_chunks: gauge!("pumpkin_subsystem_memory_bytes", "subsystem" => "encoded_chunk_cache"),
        }
    }

    pub(super) fn sample(&mut self, server: &Server) {
        let mut counts = HashMap::new();
        let mut entities = 0;
        let mut active = 0;
        let mut blocks = 0;
        let mut islands = 0;
        let mut encoded_chunk_bytes = 0;
        let mut other_players = 0;
        let mut online = 0;
        for gauge in self.worlds.values() {
            gauge.set(0);
        }
        for world in server.worlds.load().iter() {
            let snapshot = world.entities.load_full();
            entities += snapshot.len();
            for entity in snapshot.iter() {
                *counts
                    .entry(entity.get_entity().entity_type.resource_name)
                    .or_insert(0) += 1;
            }
            active += world.monitoring_active_entities.load(Relaxed);
            islands += world.monitoring_islands.load(Relaxed);
            encoded_chunk_bytes += world
                .encoded_chunk_cache
                .iter()
                .map(|entry| entry.payload.len())
                .sum::<usize>();
            blocks += world
                .block_entities
                .iter()
                .map(|chunk| chunk.len())
                .sum::<usize>();
            let count = world
                .players
                .load()
                .iter()
                .filter(|player| {
                    !matches!(player.client.as_ref(), ClientPlatform::SimulatedPlayer(_))
                })
                .count();
            online += count;
            if self.worlds.len() < MAX_WORLD_SERIES || self.worlds.contains_key(&world.uuid) {
                let gauge = self
                    .worlds
                    .entry(world.uuid)
                    .or_insert_with(|| player_world_gauge(world));
                gauge.set(count as f64);
            } else {
                other_players += count;
            }
        }
        for (&name, handle) in &self.entity_types {
            handle.set(f64::from(counts.remove(name).unwrap_or(0)));
        }
        for (name, count) in counts {
            let handle = gauge!("pumpkin_entities_by_type", "type" => name);
            handle.set(f64::from(count));
            self.entity_types.insert(name, handle);
        }
        self.entities.set(entities as f64);
        self.active_entities.set(active as f64);
        self.block_entities.set(blocks as f64);
        self.islands.set(islands as f64);
        self.encoded_chunks.set(encoded_chunk_bytes as f64);
        self.other_worlds.set(other_players as f64);
        self.plugins
            .set(server.plugin_manager.loaded_plugin_count() as f64);
        if let Some(metrics) = server.monitoring.get() {
            metrics.activity.observe_players(online);
        }
    }
}

fn player_world_gauge(world: &World) -> Gauge {
    gauge!("pumpkin_players_by_world", "world" => world.get_world_name().to_owned(), "dimension" => world.dimension.minecraft_name)
}
