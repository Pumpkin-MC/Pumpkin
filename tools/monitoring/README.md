# Pumpkin monitoring

Build with `cargo build --locked -p pumpkin --features monitoring` to enable the native `/metrics` endpoint. It listens on `0.0.0.0:9090` by default. To change the listener, set the following in `pumpkin.toml` and restart Pumpkin.

```toml
[monitoring]
address = "0.0.0.0:9090"
tick_tail_window = 6000
```

The exporter serves metrics at `/metrics` and also responds on other paths. It serves its health check at `/health`. The listener uses plain HTTP and has no authentication. If only a native scraper on the same host needs access, set the address to `127.0.0.1:9090`. An invalid address or bind failure is logged and the game server continues running.

Pumpkin loads and saves the monitoring configuration in every build. The listener starts when Pumpkin is built with the `monitoring` feature. Native plugins built for ABI version 11 can use either feature setting.

```yaml
scrape_configs:
  - job_name: pumpkin
    metrics_path: /metrics
    scrape_interval: 15s
    static_configs:
      - targets: ["127.0.0.1:9090"]
```

## Run Prometheus and Grafana with Docker

Start Pumpkin on the Docker host with monitoring enabled and its default listener. With Docker running, launch the monitoring stack from the repository root.

```sh
./tools/monitoring/up.sh
```

The first run uses OpenSSL to generate a Grafana admin password and saves it in `tools/monitoring/.env`. Later runs reuse that file. On the Docker host, open `http://127.0.0.1:3000` and sign in as `admin` with the saved password. Grafana disables self-registration and anonymous access and marks session cookies as Secure. Grafana reaches Prometheus over the Compose network at `http://prometheus:9090`. Prometheus has no published host port.

For public access, run an HTTPS reverse proxy on the Docker host and forward the Grafana domain to `http://127.0.0.1:3000`. Set `GRAFANA_ROOT_URL=https://grafana.example.com/` in `tools/monitoring/.env`, using your public Grafana URL, then run `up.sh` to apply it. Sign in using the HTTPS URL. Bind Pumpkin’s `/metrics` listener to a private host address that the Prometheus container can reach, and update the scrape target as needed. Forward only Grafana through the public proxy. [Grafana reverse proxy guide](https://grafana.com/tutorials/run-grafana-behind-a-proxy/)

**Pumpkin Overview** opens by default and links to the Tick, Networking, Chunk Management, World Simulation, Entity Simulation, Player Experience, CPU and Threading, Memory and Allocations, Plugins and Commands, and Resources and Reliability dashboards in the **Pumpkin** folder. Rate graphs need several scrapes, and the latency graph needs a connected player with a measured ping. Docker volumes retain Grafana settings and up to seven days of Prometheus data.

If Pumpkin uses a different scrape address, update the target in `tools/monitoring/prometheus.yml`. Before the first startup, make the edit and run `up.sh` as shown above. A running stack needs to be restarted to pick up the edit because Compose does not configure automatic reload. Run the following command from the repository root.

```sh
./tools/monitoring/down.sh && ./tools/monitoring/up.sh
```

This recreates the containers with the updated configuration and preserves the named volumes.

Run `./tools/monitoring/down.sh` to stop the stack and keep its data and saved password.

Dashboard panels hide automatically when none of their queries return data for the selected time range. The grid closes the gaps as panels appear and disappear.

Use the Grafana time picker to change the Peak tick time window. Prometheus records the number of ticks above five seconds from the difference between the two cumulative buckets. Until the selected range contains at least two recording samples, the panel uses the histogram estimate. For a standalone Prometheus setup, load `tick-rules.yml` through `rule_files` to enable overflow detection.

To change the scrape cadence, set `scrape_interval` in `prometheus.yml`, the rule group `interval` in `tick-rules.yml`, and Grafana's datasource `timeInterval` in `grafana-datasource.yml` to the same value, then recreate the stack. To change the slow-tail averaging window, set `monitoring.tick_tail_window` in `pumpkin.toml` to a tick count from 1 to 65,535 and restart Pumpkin. It defaults to 6,000 captured ticks, or about five minutes at 20 TPS.

## Metrics

| Metric | Meaning |
| --- | --- |
| `pumpkin_ticks_total` | Completed server ticks, including ticks while frozen or sprinting. |
| `pumpkin_tick_duration_seconds` | Histogram of tick work time, using the same duration as Pumpkin's tick statistics. |
| `pumpkin_tick_duration_min_seconds`, `pumpkin_tick_duration_max_seconds` | Shortest and longest completed ticks since the exporter started. |
| `pumpkin_tick_duration_tail_mean_seconds` | Mean of the slowest 1% or 0.1% of captured ticks in the configured tick window, selected by the `tail` label. |
| `pumpkin_tick_overruns_total` | Ticks whose work exceeded 50 ms, independent of the configured tick rate. |
| `pumpkin_tick_consecutive_overruns` | Current streak of completed ticks over 50 ms. |
| `pumpkin_tick_budget_seconds` | Configured target period. Divide average tick work by this value for budget utilization, or subtract average work from it for headroom. |
| `pumpkin_tick_interval_seconds` | Histogram of the time between starts. The reciprocal of its average gives actual tick frequency. |
| `pumpkin_tick_scheduling_delay_seconds`, `pumpkin_tick_jitter_seconds` | Histograms of deadline lateness and the absolute error in the interval between scheduled tick starts. |
| `pumpkin_tick_idle_seconds` | Histogram of time spent waiting for the next scheduled tick. |
| `pumpkin_tick_catchups_total` | Scheduled ticks following an interval where work left no time to wait. |
| `pumpkin_tick_samples_dropped_total` | Observations omitted from the histogram when the tick sample queue filled. |
| `pumpkin_world_tick_duration_seconds` | Histogram of work per world tick, labeled by world name and dimension. |
| `pumpkin_subsystem_tick_duration_seconds` | Per-world-invocation histograms for packet, chunk, player, entity, and block entity tick phases, labeled by `subsystem`. |
| `pumpkin_world_tick_samples_dropped_total` | World and subsystem observations omitted when their queue filled. |
| `pumpkin_players_online` | Connected Java and Bedrock players, sampled every five seconds. Pumpkin's simulated players are excluded. |
| `pumpkin_player_round_trip_seconds` | Histogram of the latest nonzero smoothed RTT for each connected player, sampled every five seconds. |
| `pumpkin_monitored_operations_total` | Completed attempts of the persistence operations listed below, including failures. |
| `pumpkin_internal_errors_total` | Failed attempts of those same operations. |
| `pumpkin_process_cpu_usage_ratio` | Process CPU usage every five seconds. `1` means one logical CPU was fully used and multithreaded use can exceed `1`. |
| `pumpkin_process_resident_memory_bytes` | Process RSS, sampled every five seconds. |

The reliability counters use a fixed `operation` label. `world_info_save` measures server requests to write `level.dat` after startup. `player_data_load` covers enabled player-data lookups, including successful lookups for new players with no save file. `player_data_save` covers enabled player-data writes, including autosaves. The error ratio describes these persistence operations.

Tick samples are drained every second. A large tick sprint or a delayed drain can fill the bounded queues. Completed-tick, overrun, and catch-up counters, current overrun streak, and extrema still include all ticks they measure. The slow-tail averages use at least one tick and round the number of ticks in each tail up. Histogram percentiles are estimates based on bucket boundaries. Scheduling delay, jitter, and catch-up accounting apply to scheduled ticks. World timings cover the first 32 distinct world and dimension pairs observed during the process lifetime, with additional worlds grouped under `world="other"`. Worlds can run in parallel, so their durations can overlap. CPU usage needs two samples to establish a rate. Metrics are stored in memory and reset on restart.

## PromQL examples

Actual TPS, average MSPT, and average player RTT in milliseconds over five minutes.

```promql
rate(pumpkin_ticks_total[5m])

1000 * rate(pumpkin_tick_duration_seconds_sum[5m])
  / rate(pumpkin_tick_duration_seconds_count[5m])

1000 * rate(pumpkin_player_round_trip_seconds_sum[5m])
  / rate(pumpkin_player_round_trip_seconds_count[5m])
```

Tick P99.9 and player RTT P95 in milliseconds. Use `0.50`, `0.90`, `0.95`, `0.99`, or `0.999` for tick percentiles and `0.50`, `0.95`, or `0.99` for RTT percentiles.

```promql
1000 * histogram_quantile(0.999, rate(pumpkin_tick_duration_seconds_bucket[5m]))

1000 * histogram_quantile(0.95, rate(pumpkin_player_round_trip_seconds_bucket[5m]))
```

Overruns per second, fraction of ticks that overran, and the failure fraction per operation.

```promql
rate(pumpkin_tick_overruns_total[5m])

rate(pumpkin_tick_overruns_total[5m]) / rate(pumpkin_ticks_total[5m])

rate(pumpkin_internal_errors_total[5m]) / rate(pumpkin_monitored_operations_total[5m])
```

For a server-wide failure fraction, divide `sum without (operation) (rate(pumpkin_internal_errors_total[5m]))` by `sum without (operation) (rate(pumpkin_monitored_operations_total[5m]))`. Averages and fractions have an undefined value when the corresponding window contains zero observations or attempts.

## Dashboard measurement scope

- **Networking** measures Java protocol frames and Bedrock NetherNet game traffic, excluding transport headers. Java outbound counters cover frames accepted by the buffered writer. Successful login timing ends when the transport is ready for play. Unexpected disconnects count timeouts and detected abnormal failures. The authentication ratio uses completed checks as its denominator. Encryption and decryption timings cover the Java stream cipher. TCP retransmissions and utilization come from periodically sampled Java sockets on Linux, so very short connections can fall between samples.
- **Chunk Management** measures generation from the first dispatched stage to a full chunk, with separate timings for each stage. Loading and saving timings are per I/O batch. Queue waits begin at worker submission. Serialization, deserialization, and compression timings follow the region storage path. Java chunk transmission measures batch enqueue and Bedrock measures batch sends. Cache ratios cover Level get-or-fetch requests. RSS per loaded chunk is a process-wide estimate that includes other server memory.
- **World Simulation** uses wall-clock phase timings. Scheduled tick backlog counts block and fluid ticks waiting in loaded chunks. Redstone and world border panels measure power queries and border collision checks. Queue counts are periodic snapshots and can miss short bursts.
- **CPU and Threading** estimates CPU time per tick by dividing process CPU usage by completed tick rate. System and per-core usage use `sysinfo`. Per-thread usage, context switches, and migrations are sampled from Linux process information. Rayon utilization is the average CPU usage of observed Pumpkin Rayon workers, and Rayon queue depth covers submitted chunk generation jobs. Throttle time is for the process cgroup on cgroup v2. Cache misses, branch mispredictions, and instructions per cycle depend on Linux `perf_event_open` access and hardware support. Those panels can be empty when counters are unavailable.

- **Entity Simulation** separates loaded non-player entities, the subset selected to tick, and loaded block entities. Spawn counts cover world insertions of new entities, including natural spawning, and exclude activation of saved chunk entities. Removal counts cover kills and discards, excluding chunk unloads. Island panels cover the parallel path and count zero for sequential fallback. The pathfinding queue chart shows the synchronous A* open set, using its peak depth per search. AI, physics, collisions, natural spawning, and island timings sample one in 16 observations per stage per worker. Entity serialization measures writing a batch to NBT. RSS per loaded entity divides whole-process RSS by the loaded entity count.
- **Player Experience** excludes simulated players. Peak concurrency is observed at admission and in the periodic sample. Per-world counts cap individually named series at 32. Join and time-to-first-chunk start at player construction and end at join announcement completion or the first successful server-side chunk send or enqueue. Teleport measures request to matching client input. Input delay uses the existing queued-gameplay-packet timing and includes packets other than movement.
- **Memory and Allocations** reads process and host memory in the background. PSS, process swap, page faults, and cgroup memory data depend on Linux interfaces. Cgroup utilization uses a finite cgroup v2 limit. RSS growth is a regression slope, and RSS per player includes shared server memory. The binary counts successful Rust global allocator calls, treats a successful reallocation as a new allocation and a release, and samples allocation duration once per 1,024 attempts per thread. Live Rust heap bytes report requested sizes. Native allocations that bypass Rust are outside that estimate. Glibc free arena space is a fragmentation proxy. The subsystem chart includes measured Rust heap, encoded chunk cache payloads, and estimated Wasm linear memory. These series overlap.
- **Plugins and Commands** counts loaded plugins and measures initialization, event dispatch and handlers, unload, and IPC. The failure rate uses completed loader calls, lifecycle callbacks, IPC, and Wasm event callbacks with explicit outcomes. Native event handlers return no outcome. API rates cover instrumented native Context methods and Wasmtime host transitions. Wasm segment times can include scheduling waits. Wasm memory estimates approved unshared linear-memory growth over live stores and can overstate memory after failed growth. Native plugin memory cannot be isolated from process RSS. Command counters use dispatched input and count explicit parse or execution errors, including disabled commands.
