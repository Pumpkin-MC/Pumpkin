use crate::{net::ClientPlatform, server::Server};
use axum::{
    Router,
    extract::State,
    http::{StatusCode, header::CONTENT_TYPE},
    response::IntoResponse,
    routing::any,
};
use metrics::{Gauge, Histogram, describe_gauge, describe_histogram, gauge, histogram};
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle, PrometheusRecorder};
use std::{
    net::SocketAddr,
    num::NonZeroUsize,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
use tokio::{net::TcpListener, time::MissedTickBehavior};
use tracing::{info, warn};

mod ticks;
pub use ticks::{PreviousTick, TickSample};
use ticks::{TICK_SAMPLE_CAPACITY, TickCollector, TickMetrics};

const PLAYER_RTT: &str = "pumpkin_player_round_trip_seconds";
const TICK_BUCKETS: &[f64] = &[
    0.00025, 0.0005, 0.001, 0.0025, 0.005, 0.01, 0.02, 0.03, 0.04, 0.045, 0.05, 0.055, 0.06, 0.075,
    0.1, 0.15, 0.25, 0.5, 1.0, 2.0, 5.0,
];
const RTT_BUCKETS: &[f64] = &[
    0.001, 0.0025, 0.005, 0.01, 0.02, 0.03, 0.04, 0.05, 0.06, 0.075, 0.1, 0.15, 0.2, 0.3, 0.5,
    0.75, 1.0, 2.0, 5.0, 10.0,
];

pub struct Monitoring {
    pub(crate) tick: TickMetrics,
}

impl Monitoring {
    fn register() -> Self {
        Self {
            tick: TickMetrics::register(TICK_SAMPLE_CAPACITY),
        }
    }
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
        .set_buckets_for_metric(Matcher::Full(PLAYER_RTT.into()), RTT_BUCKETS)
}

pub async fn start(server: &Arc<Server>) {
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
    let listener = match TcpListener::bind(address).await {
        Ok(listener) => listener,
        Err(err) => {
            warn!("Failed to start Prometheus endpoint at {address}: {err}");
            return;
        }
    };

    let recorder = Arc::new(builder.build_recorder());
    let (background, tick_collector) = metrics::with_local_recorder(recorder.as_ref(), || {
        server.set_monitoring(Monitoring::register());
        (
            BackgroundMetrics::register(),
            TickCollector::register(NonZeroUsize::from(config.tick_tail_window).get()),
        )
    });

    let app = Router::new()
        .route("/health", any(|| async { "OK" }))
        .fallback(render_metrics)
        .with_state(recorder.handle());
    let address = listener.local_addr().unwrap_or(address);
    info!("Prometheus metrics endpoint is listening on http://{address}/metrics");
    let stop = server.stop_token.clone();
    server.spawn_task(async move {
        if let Err(err) = axum::serve(listener, app)
            .with_graceful_shutdown(stop.cancelled_owned())
            .await
        {
            warn!("Prometheus endpoint stopped: {err}");
        }
    });
    server.spawn_task(collect_ticks(server.clone(), recorder, tick_collector));
    server.spawn_task(collect_background(server.clone(), background));
}

async fn render_metrics(
    State(handle): State<PrometheusHandle>,
) -> Result<impl IntoResponse, StatusCode> {
    let metrics = tokio::task::spawn_blocking(move || handle.render())
        .await
        .map_err(|err| {
            warn!("Failed to render Prometheus metrics: {err}");
            StatusCode::INTERNAL_SERVER_ERROR
        })?;
    Ok((
        [(CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8")],
        metrics,
    ))
}

async fn collect_ticks(
    server: Arc<Server>,
    recorder: Arc<PrometheusRecorder>,
    mut collector: TickCollector,
) {
    let Some(monitoring) = server.monitoring() else {
        return;
    };
    let handle = recorder.handle();
    let mut interval = tokio::time::interval(Duration::from_secs(1));
    interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            () = server.stop_token.cancelled() => break,
            _ = interval.tick() => {
                metrics::with_local_recorder(recorder.as_ref(), || {
                    collector.collect(&monitoring.tick, server.tick_rate_manager.nanoseconds_per_tick());
                });
                handle.run_upkeep();
            }
        }
    }
}

async fn collect_background(server: Arc<Server>, metrics: BackgroundMetrics) {
    let mut sampler = match sysinfo::get_current_pid()
        .and_then(|pid| System::new().map(|system| (pid, system)))
    {
        Ok((pid, system)) => Some((pid, system)),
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
        if let Some((pid, mut system)) = sampler.take() {
            let refresh = tokio::task::spawn_blocking(move || {
                system.refresh_processes_specifics(
                    ProcessesToUpdate::Some(&[pid]),
                    true,
                    ProcessRefreshKind::nothing()
                        .without_tasks()
                        .with_cpu()
                        .with_memory(),
                );
                system
            });
            match refresh.await {
                Ok(system) => {
                    if let Some(process) = system.process(pid) {
                        metrics.rss.set(process.memory() as f64);
                        if cpu_has_baseline {
                            metrics.cpu.set(f64::from(process.cpu_usage()) / 100.0);
                        }
                        cpu_has_baseline = true;
                    }
                    sampler = Some((pid, system));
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
    use crate::test_support::TestServer;

    #[tokio::test]
    async fn a_failed_monitoring_bind_does_not_spawn_an_upkeep_task()
    -> Result<(), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?.to_string();
        let server = TestServer::start(async move |folder| {
            crate::entity::ai::test_support::server_with(folder, |config| {
                config.monitoring.address = address;
            })
            .await
        })?;
        let runtime = tokio::runtime::Handle::current().metrics();
        let tasks_before = runtime.num_alive_tasks();

        start(&server).await;

        assert_eq!(runtime.num_alive_tasks(), tasks_before);
        Ok(())
    }
}
