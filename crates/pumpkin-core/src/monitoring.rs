use crate::{net::ClientPlatform, server::Server};
use metrics::{
    Counter, Gauge, Histogram, counter, describe_counter, describe_gauge, describe_histogram,
    gauge, histogram,
};
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusRecorder};
use std::{
    net::SocketAddr,
    num::NonZeroUsize,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
use tokio::time::MissedTickBehavior;
use tracing::{info, warn};

pub mod activity;
mod cpu;
pub mod memory;
pub mod network;
#[cfg(target_os = "linux")]
pub mod tcp;
mod ticks;
pub mod world;
pub use ticks::{PreviousTick, TickSample};
use ticks::{TICK_SAMPLE_CAPACITY, TickCollector, TickMetrics};

const PLAYER_RTT: &str = "pumpkin_player_round_trip_seconds";
const TICK_BUCKETS: &[f64] = &[
    0.00025, 0.0005, 0.001, 0.0025, 0.005, 0.01, 0.02, 0.03, 0.04, 0.045, 0.05, 0.055, 0.06, 0.075,
    0.1, 0.15, 0.25, 0.5, 1.0, 2.0, 5.0,
];
const COUNT_BUCKETS: &[f64] = &[
    1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 64.0, 128.0, 256.0, 512.0, 1024.0,
];
const RTT_BUCKETS: &[f64] = &[
    0.001, 0.0025, 0.005, 0.01, 0.02, 0.03, 0.04, 0.05, 0.06, 0.075, 0.1, 0.15, 0.2, 0.3, 0.5,
    0.75, 1.0, 2.0, 5.0, 10.0,
];

pub struct Monitoring {
    pub(crate) tick: TickMetrics,
    pub(crate) activity: Arc<activity::Activity>,
    pub(crate) network: network::NetworkMetrics,
    pub(crate) world: Arc<world::WorldCollector>,
    pub(crate) world_info_save: OperationMetrics,
}

impl Monitoring {
    fn register() -> Self {
        describe_counter!(
            "pumpkin_monitored_operations_total",
            "Completed attempts of monitored persistence operations."
        );
        describe_counter!(
            "pumpkin_internal_errors_total",
            "Failed attempts of monitored persistence operations."
        );
        Self {
            tick: TickMetrics::register(TICK_SAMPLE_CAPACITY),
            activity: Arc::new(activity::Activity::register()),
            network: network::NetworkMetrics::register(),
            world: Arc::new(world::WorldCollector::register()),
            world_info_save: OperationMetrics::register("world_info_save"),
        }
    }
}

#[derive(Clone)]
pub struct OperationMetrics {
    operations: Counter,
    errors: Counter,
}

impl OperationMetrics {
    fn register(operation: &'static str) -> Self {
        Self {
            operations: counter!("pumpkin_monitored_operations_total", "operation" => operation),
            errors: counter!("pumpkin_internal_errors_total", "operation" => operation),
        }
    }

    pub(crate) fn record(&self, failed: bool) {
        self.operations.increment(1);
        if failed {
            self.errors.increment(1);
        }
    }
}

pub struct PlayerDataMetrics {
    pub(crate) load: OperationMetrics,
    pub(crate) save: OperationMetrics,
}

struct BackgroundMetrics {
    players: Gauge,
    player_rtt: Histogram,
    cpu: Gauge,
    rss: Gauge,
}

impl BackgroundMetrics {
    fn register() -> Self {
        describe_gauge!(
            "pumpkin_players_online",
            "Connected players across all worlds."
        );
        describe_histogram!(PLAYER_RTT, "Sampled player round-trip time in seconds.");
        describe_gauge!(
            "pumpkin_process_cpu_usage_ratio",
            "Process CPU utilization, where 1 represents one fully used logical CPU."
        );
        describe_gauge!(
            "pumpkin_process_resident_memory_bytes",
            "Process resident memory in bytes."
        );
        Self {
            players: gauge!("pumpkin_players_online"),
            player_rtt: histogram!(PLAYER_RTT),
            cpu: gauge!("pumpkin_process_cpu_usage_ratio"),
            rss: gauge!("pumpkin_process_resident_memory_bytes"),
        }
    }

    fn collect_players(&self, server: &Server) {
        let mut online = 0;
        server.for_each_player(|player| {
            if matches!(player.client.as_ref(), ClientPlatform::SimulatedPlayer(_)) {
                return;
            }
            online += 1;
            let millis = player.ping.load(Ordering::Relaxed);
            if millis > 0 {
                self.player_rtt
                    .record(Duration::from_millis(u64::from(millis)));
            }
        });
        self.players.set(online);
    }
}

fn exporter_builder() -> Result<PrometheusBuilder, metrics_exporter_prometheus::BuildError> {
    use metrics_exporter_prometheus::Matcher;

    PrometheusBuilder::new()
        .set_buckets(TICK_BUCKETS)?
        .set_buckets_for_metric(Matcher::Full(PLAYER_RTT.into()), RTT_BUCKETS)?
        .set_buckets_for_metric(
            Matcher::Full("pumpkin_entity_island_size".into()),
            COUNT_BUCKETS,
        )?
        .set_buckets_for_metric(
            Matcher::Full("pumpkin_pathfinding_open_set_size".into()),
            COUNT_BUCKETS,
        )?
        .set_buckets_for_metric(
            Matcher::Full("pumpkin_allocator_allocation_duration_seconds".into()),
            &[
                0.000_000_1,
                0.000_000_5,
                0.000_001,
                0.000_005,
                0.000_01,
                0.000_05,
                0.000_1,
                0.001,
                0.01,
            ],
        )
}

pub fn start(server: &Arc<Server>) {
    let config = &server.advanced_config.monitoring;
    let configured_address = &config.address;
    let address = match configured_address.parse::<SocketAddr>() {
        Ok(address) => address,
        Err(err) => {
            warn!("Invalid Prometheus listening address {configured_address:?}: {err}");
            return;
        }
    };
    let builder = match exporter_builder() {
        Ok(builder) => builder,
        Err(err) => {
            warn!("Failed to configure Prometheus metrics: {err}");
            return;
        }
    };
    let (recorder, exporter) = match builder
        .with_http_listener(address)
        .upkeep_timeout(Duration::from_secs(1))
        .build()
    {
        Ok(exporter) => exporter,
        Err(err) => {
            warn!("Failed to start Prometheus endpoint at {address}: {err}");
            return;
        }
    };

    let recorder = Arc::new(recorder);
    let (background, tick_collector, cpu, population, memory) =
        metrics::with_local_recorder(recorder.as_ref(), || {
            server.set_monitoring(Monitoring::register());
            let _ = server
                .player_data_storage
                .monitoring
                .set(PlayerDataMetrics {
                    load: OperationMetrics::register("player_data_load"),
                    save: OperationMetrics::register("player_data_save"),
                });
            (
                BackgroundMetrics::register(),
                TickCollector::register(NonZeroUsize::from(config.tick_tail_window).get()),
                cpu::CpuMetrics::register(),
                activity::Population::register(),
                memory::MemoryMetrics::register(),
            )
        });

    if let Some(monitoring) = server.monitoring() {
        for world in server.worlds.load().iter() {
            world.level.attach_monitoring(&monitoring.world.metrics);
            let _ = world.monitoring_activity.set(monitoring.activity.clone());
        }
    }
    info!("Prometheus metrics endpoint is listening on http://{address}/metrics");
    let stop = server.stop_token.clone();
    server.spawn_task(async move {
        tokio::select! {
            result = exporter => {
                if let Err(err) = result {
                    warn!("Prometheus endpoint stopped: {err:?}");
                }
            }
            () = stop.cancelled() => {}
        }
    });
    server.spawn_task(collect_ticks(
        server.clone(),
        recorder.clone(),
        tick_collector,
    ));
    server.spawn_task(collect_background(
        server.clone(),
        background,
        recorder,
        cpu,
        population,
        memory,
    ));
}

async fn collect_ticks(
    server: Arc<Server>,
    recorder: Arc<PrometheusRecorder>,
    mut collector: TickCollector,
) {
    let Some(monitoring) = server.monitoring() else {
        return;
    };
    let mut interval = tokio::time::interval(Duration::from_secs(1));
    interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            () = server.stop_token.cancelled() => break,
            _ = interval.tick() => {
                metrics::with_local_recorder(recorder.as_ref(), || {
                    collector.collect(&monitoring.tick, server.tick_rate_manager.nanoseconds_per_tick());
                });
                monitoring.network.collect();
                monitoring.world.collect();
                monitoring.activity.collect();
            }
        }
    }
}

async fn collect_background(
    server: Arc<Server>,
    metrics: BackgroundMetrics,
    recorder: Arc<PrometheusRecorder>,
    cpu: cpu::CpuMetrics,
    mut population: activity::Population,
    memory: memory::MemoryMetrics,
) {
    let mut sampler = match sysinfo::get_current_pid()
        .and_then(|pid| System::new().map(|system| (pid, system)))
    {
        Ok((pid, system)) => Some((pid, system, cpu, memory)),
        Err(err) => {
            warn!("Failed to initialize process resource sampling for Prometheus: {err}");
            None
        }
    };
    let mut cpu_has_baseline = false;
    let mut interval = tokio::time::interval(Duration::from_secs(5));
    interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            () = server.stop_token.cancelled() => break,
            _ = interval.tick() => {}
        }
        metrics.collect_players(&server);
        if let Some(monitoring) = server.monitoring() {
            monitoring.network.sample_queues(&server);
            let world = monitoring.world.clone();
            let snapshot = server.clone();
            let population_recorder = recorder.clone();
            match tokio::task::spawn_blocking(move || {
                world.sample(&snapshot);
                metrics::with_local_recorder(population_recorder.as_ref(), || {
                    population.sample(&snapshot);
                });
                population
            })
            .await
            {
                Ok(sampled) => population = sampled,
                Err(err) => {
                    warn!("Failed to sample server workload for Prometheus: {err}");
                    break;
                }
            }
            #[cfg(target_os = "linux")]
            {
                let tcp = monitoring.network.tcp.clone();
                let _ = tokio::task::spawn_blocking(move || tcp.sample()).await;
            }
        }
        if let Some((pid, mut system, mut cpu, mut memory)) = sampler.take() {
            let recorder = recorder.clone();
            let refresh = tokio::task::spawn_blocking(move || {
                system.refresh_processes_specifics(
                    ProcessesToUpdate::Some(&[pid]),
                    true,
                    ProcessRefreshKind::nothing()
                        .without_tasks()
                        .with_cpu()
                        .with_memory(),
                );
                cpu.sample(&mut system, recorder.as_ref());
                metrics::with_local_recorder(recorder.as_ref(), || memory.sample(&mut system, pid));
                (system, cpu, memory)
            });
            match refresh.await {
                Ok((system, cpu, memory)) => {
                    if let Some(process) = system.process(pid) {
                        metrics.rss.set(process.memory() as f64);
                        if cpu_has_baseline {
                            metrics.cpu.set(f64::from(process.cpu_usage()) / 100.0);
                        }
                        cpu_has_baseline = true;
                    }
                    sampler = Some((pid, system, cpu, memory));
                }
                Err(err) => {
                    warn!("Failed to sample process resources for Prometheus: {err}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_world_info_save_outcomes() -> Result<(), metrics_exporter_prometheus::BuildError> {
        let recorder = exporter_builder()?.build_recorder();
        let metrics = metrics::with_local_recorder(&recorder, Monitoring::register);
        metrics.world_info_save.record(false);
        metrics.world_info_save.record(true);

        let body = recorder.handle().render();
        assert!(
            body.contains("pumpkin_monitored_operations_total{operation=\"world_info_save\"} 2\n")
        );
        assert!(body.contains("pumpkin_internal_errors_total{operation=\"world_info_save\"} 1\n"));
        Ok(())
    }
}
