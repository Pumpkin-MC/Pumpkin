use metrics::{Gauge, describe_gauge, gauge};
use std::time::Instant;

const MAX_CORES: usize = 512;

pub(super) struct CpuMetrics {
    system: Gauge,
    cores: Vec<Gauge>,
    #[cfg(target_os = "linux")]
    linux: linux::LinuxCpu,
    sampled_at: Option<Instant>,
}

impl CpuMetrics {
    pub(super) fn register() -> Self {
        describe_gauge!(
            "pumpkin_system_cpu_utilization_ratio",
            "System CPU utilization across all cores."
        );
        describe_gauge!(
            "pumpkin_core_cpu_utilization_ratio",
            "CPU utilization for each logical core."
        );
        Self {
            system: gauge!("pumpkin_system_cpu_utilization_ratio"),
            cores: Vec::new(),
            #[cfg(target_os = "linux")]
            linux: linux::LinuxCpu::register(),
            sampled_at: None,
        }
    }

    pub(super) fn sample(
        &mut self,
        system: &mut sysinfo::System,
        recorder: &metrics_exporter_prometheus::PrometheusRecorder,
    ) {
        system.refresh_cpu_usage();
        let now = Instant::now();
        let window = self
            .sampled_at
            .replace(now)
            .map(|previous| now.duration_since(previous));
        metrics::with_local_recorder(recorder, || {
            if window.is_some() {
                self.system
                    .set(f64::from(system.global_cpu_usage()) / 100.0);
                for (index, cpu) in system.cpus().iter().take(MAX_CORES).enumerate() {
                    if index == self.cores.len() {
                        self.cores.push(gauge!("pumpkin_core_cpu_utilization_ratio", "core" => index.to_string()));
                    }
                    self.cores[index].set(f64::from(cpu.usage()) / 100.0);
                }
            }
            #[cfg(target_os = "linux")]
            self.linux.sample(window);
        });
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use metrics::{Counter, Gauge, counter, describe_counter, describe_gauge, gauge};
    use std::{
        collections::HashMap,
        fs::{self, File},
        io::Read,
        os::fd::FromRawFd,
        path::PathBuf,
        time::Duration,
    };

    const MAX_THREADS: usize = 256;
    const MAX_PERF_THREADS: usize = 64;
    const PERF_COUNTERS: [(&str, u64); 4] = [
        ("cycles", 0),
        ("instructions", 1),
        ("cache_misses", 3),
        ("branch_mispredictions", 5),
    ];

    pub(super) struct LinuxCpu {
        threads: Gauge,
        rayon: Gauge,
        switches: Counter,
        migrations: Counter,
        throttle: Option<(PathBuf, Gauge)>,
        slots: Vec<Gauge>,
        tasks: HashMap<i32, Task>,
        hardware: [Counter; PERF_COUNTERS.len()],
        perf_available: Gauge,
        clock_hz: f64,
        perf_permitted: bool,
    }

    struct Task {
        start_time: u64,
        cpu: u64,
        switches: u64,
        migrations: u64,
        slot: usize,
        perf: Option<[Option<PerfCounter>; PERF_COUNTERS.len()]>,
    }

    impl LinuxCpu {
        pub(super) fn register() -> Self {
            describe_gauge!(
                "pumpkin_process_threads",
                "Number of threads in the process."
            );
            describe_gauge!(
                "pumpkin_thread_cpu_utilization_ratio",
                "CPU utilization of a process thread slot, with 1 representing one CPU."
            );
            describe_gauge!(
                "pumpkin_rayon_worker_cpu_utilization_ratio",
                "Average CPU utilization of observed Rayon workers."
            );
            describe_counter!(
                "pumpkin_process_context_switches_total",
                "Context switches observed on process threads."
            );
            describe_counter!(
                "pumpkin_process_cpu_migrations_total",
                "CPU migrations observed on process threads."
            );
            describe_gauge!(
                "pumpkin_cgroup_cpu_throttled_seconds",
                "Accumulated CPU throttling time for the process cgroup."
            );
            describe_counter!(
                "pumpkin_process_hardware_events_total",
                "Sampled CPU hardware events for the ticker and Rayon workers."
            );
            describe_gauge!(
                "pumpkin_process_hardware_counters_available",
                "Whether Linux allowed hardware counter collection."
            );
            // SAFETY: sysconf has no pointer arguments and this selector is defined by POSIX.
            let clock_hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
            Self {
                threads: gauge!("pumpkin_process_threads"),
                rayon: gauge!("pumpkin_rayon_worker_cpu_utilization_ratio"),
                switches: counter!("pumpkin_process_context_switches_total"),
                migrations: counter!("pumpkin_process_cpu_migrations_total"),
                throttle: cgroup_cpu_file()
                    .map(|file| (file, gauge!("pumpkin_cgroup_cpu_throttled_seconds"))),
                slots: Vec::new(),
                tasks: HashMap::new(),
                hardware: PERF_COUNTERS.map(
                    |(name, _)| counter!("pumpkin_process_hardware_events_total", "event" => name),
                ),
                perf_available: gauge!("pumpkin_process_hardware_counters_available"),
                clock_hz,
                perf_permitted: true,
            }
        }

        #[expect(
            clippy::too_many_lines,
            reason = "Derives process, thread, and Rayon CPU metrics from the same thread snapshot."
        )]
        pub(super) fn sample(&mut self, window: Option<Duration>) {
            if let Some((file, gauge)) = &self.throttle
                && let Ok(stat) = fs::read_to_string(file)
                && let Some(micros) = stat
                    .lines()
                    .find_map(|line| line.strip_prefix("throttled_usec ")?.parse::<u64>().ok())
            {
                gauge.set(Duration::from_micros(micros));
            }

            let Ok(dirs) = fs::read_dir("/proc/self/task") else {
                return;
            };
            let mut ids: Vec<_> = dirs
                .flatten()
                .filter_map(|entry| entry.file_name().to_str()?.parse::<i32>().ok())
                .collect();
            ids.sort_unstable();
            self.threads.set(ids.len() as f64);
            ids.truncate(MAX_THREADS);
            let mut occupied = [false; MAX_THREADS];
            self.tasks.retain(|tid, task| {
                let live = ids.binary_search(tid).is_ok();
                occupied[task.slot] = live;
                if !live {
                    self.slots[task.slot].set(0.0);
                }
                live
            });
            let mut rayon_total = 0.0;
            let mut rayon_workers = 0u32;

            for tid in ids {
                let Ok(stat) = fs::read_to_string(format!("/proc/self/task/{tid}/stat")) else {
                    continue;
                };
                let Some((name, rest)) = stat
                    .split_once('(')
                    .and_then(|(_, stat)| stat.rsplit_once(')'))
                else {
                    continue;
                };
                let fields: Vec<_> = rest.split_whitespace().take(20).collect();
                let Some(cpu) = fields
                    .get(11)
                    .and_then(|value| value.parse::<u64>().ok())
                    .zip(fields.get(12).and_then(|value| value.parse::<u64>().ok()))
                    .map(|(u, s)| u + s)
                else {
                    continue;
                };
                let Some(start_time) = fields.get(19).and_then(|value| value.parse::<u64>().ok())
                else {
                    continue;
                };
                let is_rayon = ["Simulation-", "Compute-", "ChunkGen-", "Rayon-Worker-"]
                    .iter()
                    .any(|prefix| name.starts_with(prefix));
                let sched =
                    fs::read_to_string(format!("/proc/self/task/{tid}/sched")).unwrap_or_default();
                let metric = |key: &str| {
                    sched
                        .lines()
                        .filter_map(|line| line.split_once(':'))
                        .find(|(name, _)| name.trim() == key)
                        .and_then(|(_, value)| value.trim().parse::<u64>().ok())
                        .unwrap_or_default()
                };
                let (switches, migrations) = (metric("nr_switches"), metric("se.nr_migrations"));

                if self
                    .tasks
                    .get(&tid)
                    .is_some_and(|task| task.start_time != start_time)
                    && let Some(previous) = self.tasks.remove(&tid)
                {
                    occupied[previous.slot] = false;
                }
                if let Some(task) = self.tasks.get_mut(&tid) {
                    if let Some(window) = window {
                        let utilization = cpu.saturating_sub(task.cpu) as f64
                            / self.clock_hz
                            / window.as_secs_f64();
                        self.slots[task.slot].set(utilization);
                        if is_rayon {
                            rayon_total += utilization;
                            rayon_workers += 1;
                        }
                    }
                    self.switches
                        .increment(switches.saturating_sub(task.switches));
                    self.migrations
                        .increment(migrations.saturating_sub(task.migrations));
                    task.cpu = cpu;
                    task.switches = switches;
                    task.migrations = migrations;
                    if let Some(perf) = &mut task.perf {
                        for (handle, event) in self.hardware.iter().zip(perf.iter_mut()) {
                            if let Some(event) = event
                                && let Some(delta) = event.delta()
                            {
                                handle.increment(delta);
                            }
                        }
                    }
                } else if let Some(slot) = occupied.iter().position(|used| !used) {
                    occupied[slot] = true;
                    if slot == self.slots.len() {
                        self.slots.push(gauge!("pumpkin_thread_cpu_utilization_ratio", "thread_slot" => slot.to_string()));
                    }
                    let tracked = self
                        .tasks
                        .values()
                        .filter(|task| task.perf.is_some())
                        .count();
                    let perf = if self.perf_permitted
                        && tracked < MAX_PERF_THREADS
                        && (is_rayon || name == "Server-Ticker")
                    {
                        let events =
                            PERF_COUNTERS.map(|(_, config)| PerfCounter::open(tid, config));
                        if events.iter().any(Option::is_some) {
                            self.perf_available.set(1.0);
                            Some(events)
                        } else {
                            self.perf_permitted = false;
                            None
                        }
                    } else {
                        None
                    };
                    self.tasks.insert(
                        tid,
                        Task {
                            start_time,
                            cpu,
                            switches,
                            migrations,
                            slot,
                            perf,
                        },
                    );
                }
            }
            self.rayon
                .set(rayon_total / f64::from(rayon_workers.max(1)));
        }
    }

    fn cgroup_cpu_file() -> Option<PathBuf> {
        let cgroup = fs::read_to_string("/proc/self/cgroup").ok()?;
        let path = cgroup.lines().find_map(|line| line.strip_prefix("0::/"))?;
        let file = PathBuf::from("/sys/fs/cgroup").join(path).join("cpu.stat");
        file.is_file().then_some(file)
    }

    // PERF_ATTR_SIZE_VER0, the Linux perf_event_open ABI prefix.
    #[repr(C)]
    struct PerfAttr {
        kind: u32,
        size: u32,
        config: u64,
        sample_period: u64,
        sample_type: u64,
        read_format: u64,
        flags: u64,
        wakeup_events: u32,
        bp_type: u32,
        config1: u64,
    }

    struct PerfCounter {
        fd: File,
        last: [u64; 3],
    }

    impl PerfCounter {
        fn open(tid: i32, config: u64) -> Option<Self> {
            let attr = PerfAttr {
                kind: 0, // PERF_TYPE_HARDWARE
                size: size_of::<PerfAttr>() as u32,
                config,
                sample_period: 0,
                sample_type: 0,
                read_format: 0b11, // PERF_FORMAT_TOTAL_TIME_ENABLED | PERF_FORMAT_TOTAL_TIME_RUNNING
                flags: 0b110_0000, // Exclude kernel and hypervisor.
                wakeup_events: 0,
                bp_type: 0,
                config1: 0,
            };
            // SAFETY: attr has the original Linux ABI layout and lives for the syscall.
            let fd = unsafe {
                libc::syscall(
                    libc::SYS_perf_event_open,
                    &raw const attr,
                    tid,
                    -1i32,
                    -1i32,
                    1u64 << 3,
                )
            };
            if fd < 0 {
                return None;
            }
            // SAFETY: A nonnegative syscall result is a new owned file descriptor.
            let fd = unsafe { File::from_raw_fd(fd as i32) };
            Some(Self { fd, last: [0; 3] })
        }

        fn delta(&mut self) -> Option<u64> {
            let mut bytes = [0u8; 24];
            self.fd.read_exact(&mut bytes).ok()?;
            let now = std::array::from_fn(|index| {
                u64::from_ne_bytes(
                    bytes[index * 8..(index + 1) * 8]
                        .try_into()
                        .unwrap_or_default(),
                )
            });
            let [count, enabled, running] =
                std::array::from_fn(|index| now[index].saturating_sub(self.last[index]));
            self.last = now;
            (running > 0).then(|| {
                ((u128::from(count) * u128::from(enabled)) / u128::from(running))
                    .min(u128::from(u64::MAX)) as u64
            })
        }
    }
}
