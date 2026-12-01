use crate::world::World;
use crossbeam::queue::ArrayQueue;
use metrics::{
    Counter, Gauge, Histogram, counter, describe_counter, describe_gauge, describe_histogram,
    gauge, histogram,
};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};

const OVERRUN_THRESHOLD: Duration = Duration::from_millis(50);
pub(super) const TICK_SAMPLE_CAPACITY: usize = 8192;
const WORLD_SAMPLE_CAPACITY: usize = 4096;
const MAX_WORLD_SERIES: usize = 32;
const SUBSYSTEMS: [&str; 5] = ["packets", "chunks", "players", "entities", "block_entities"];
const WORLD_TICK_DURATION: &str = "pumpkin_world_tick_duration_seconds";
const SUBSYSTEM_TICK_DURATION: &str = "pumpkin_subsystem_tick_duration_seconds";
const TAIL_AVERAGE: &str = "pumpkin_tick_duration_tail_mean_seconds";

pub struct PreviousTick {
    pub started_at: i64,
    pub wait_started_at: i64,
    pub deadline: i64,
    pub period: i64,
}

#[derive(Default)]
pub struct TickSample {
    work: Duration,
    interval: Option<Duration>,
    delay: Option<Duration>,
    jitter: Option<Duration>,
    idle: Option<Duration>,
    catch_up: bool,
}

impl TickSample {
    pub(crate) fn new(
        work: i64,
        started_at: i64,
        scheduled_at: i64,
        period: i64,
        previous: Option<&PreviousTick>,
    ) -> Self {
        let mut sample = Self {
            work: Duration::from_nanos(work as u64),
            delay: (period > 0)
                .then(|| Duration::from_nanos((started_at - scheduled_at).max(0) as u64)),
            ..Self::default()
        };
        if let Some(previous) = previous {
            let interval = started_at - previous.started_at;
            sample.interval = Some(Duration::from_nanos(interval as u64));
            if previous.period > 0 {
                let bypassed_wait = previous.wait_started_at >= previous.deadline;
                let idle = if bypassed_wait {
                    0
                } else {
                    started_at - previous.wait_started_at
                };
                sample.idle = Some(Duration::from_nanos(idle as u64));
                if period > 0 {
                    sample.catch_up = bypassed_wait;
                    sample.jitter = Some(Duration::from_nanos(interval.abs_diff(previous.period)));
                }
            }
        }
        sample
    }
}

struct WorldSample {
    world: Arc<World>,
    work: Duration,
    phases: [Duration; SUBSYSTEMS.len()],
}

pub struct TickMetrics {
    samples: ArrayQueue<TickSample>,
    world_samples: ArrayQueue<WorldSample>,
    min_nanos: AtomicI64,
    max_nanos: AtomicI64,
    min: Gauge,
    max: Gauge,
    streak: Gauge,
    completed: Counter,
    overruns: Counter,
    catch_ups: Counter,
    dropped: Counter,
    world_dropped: Counter,
}

impl TickMetrics {
    pub(super) fn register(capacity: usize) -> Self {
        describe_counter!("pumpkin_ticks_total", "Completed server ticks.");
        describe_counter!(
            "pumpkin_tick_overruns_total",
            "Completed ticks whose work exceeded 50 milliseconds."
        );
        describe_counter!(
            "pumpkin_tick_catchups_total",
            "Scheduled ticks following an interval with no remaining time to wait."
        );
        describe_counter!(
            "pumpkin_tick_samples_dropped_total",
            "Tick duration samples dropped because the monitoring queue was full."
        );
        describe_counter!(
            "pumpkin_world_tick_samples_dropped_total",
            "World and subsystem timing samples dropped because the monitoring queue was full."
        );
        describe_gauge!(
            "pumpkin_tick_duration_min_seconds",
            "Shortest tick work time since startup, in seconds."
        );
        describe_gauge!(
            "pumpkin_tick_duration_max_seconds",
            "Longest tick work time since startup, in seconds."
        );
        describe_gauge!(
            "pumpkin_tick_consecutive_overruns",
            "Current run of consecutive ticks exceeding 50 milliseconds."
        );

        Self {
            samples: ArrayQueue::new(capacity),
            world_samples: ArrayQueue::new(WORLD_SAMPLE_CAPACITY),
            min_nanos: AtomicI64::new(i64::MAX),
            max_nanos: AtomicI64::new(0),
            min: gauge!("pumpkin_tick_duration_min_seconds"),
            max: gauge!("pumpkin_tick_duration_max_seconds"),
            streak: gauge!("pumpkin_tick_consecutive_overruns"),
            completed: counter!("pumpkin_ticks_total"),
            overruns: counter!("pumpkin_tick_overruns_total"),
            catch_ups: counter!("pumpkin_tick_catchups_total"),
            dropped: counter!("pumpkin_tick_samples_dropped_total"),
            world_dropped: counter!("pumpkin_world_tick_samples_dropped_total"),
        }
    }

    pub(crate) fn record(&self, sample: TickSample) {
        self.completed.increment(1);
        if sample.work > OVERRUN_THRESHOLD {
            self.overruns.increment(1);
            self.streak.increment(1.0);
        } else {
            self.streak.set(0.0);
        }
        if sample.catch_up {
            self.catch_ups.increment(1);
        }

        // The server ticker is the only writer. Keep extrema exact even when the queue fills.
        let nanos = sample.work.as_nanos() as i64;
        if nanos < self.min_nanos.load(Ordering::Relaxed) {
            self.min_nanos.store(nanos, Ordering::Relaxed);
            self.min.set(sample.work);
        }
        if nanos > self.max_nanos.load(Ordering::Relaxed) {
            self.max_nanos.store(nanos, Ordering::Relaxed);
            self.max.set(sample.work);
        }

        if self.samples.push(sample).is_err() {
            self.dropped.increment(1);
        }
    }

    pub(crate) fn record_world(
        &self,
        world: &Arc<World>,
        work: Duration,
        phases: [Duration; SUBSYSTEMS.len()],
    ) {
        if self
            .world_samples
            .push(WorldSample {
                world: world.clone(),
                work,
                phases,
            })
            .is_err()
        {
            self.world_dropped.increment(1);
        }
    }
}

pub(super) struct TickCollector {
    work: Histogram,
    interval: Histogram,
    delay: Histogram,
    jitter: Histogram,
    idle: Histogram,
    budget: Gauge,
    worst_percent: Gauge,
    worst_tenth: Gauge,
    tail_window: usize,
    recent: VecDeque<Duration>,
    ranked: Vec<Duration>,
    worlds: HashMap<String, HashMap<&'static str, Histogram>>,
    world_series: usize,
    other_worlds: Histogram,
    subsystems: [Histogram; SUBSYSTEMS.len()],
}

impl TickCollector {
    pub(super) fn register(tail_window: usize) -> Self {
        describe_histogram!(
            "pumpkin_tick_duration_seconds",
            "Completed tick work time in seconds."
        );
        describe_histogram!(
            "pumpkin_tick_interval_seconds",
            "Time between consecutive tick starts in seconds."
        );
        describe_histogram!(
            "pumpkin_tick_scheduling_delay_seconds",
            "Time a scheduled tick started after its deadline in seconds."
        );
        describe_histogram!(
            "pumpkin_tick_jitter_seconds",
            "Absolute difference between the actual and scheduled tick interval in seconds."
        );
        describe_histogram!(
            "pumpkin_tick_idle_seconds",
            "Time the ticker spent waiting for its next scheduled tick in seconds."
        );
        describe_gauge!(
            "pumpkin_tick_budget_seconds",
            "Target tick period in seconds."
        );
        describe_gauge!(
            TAIL_AVERAGE,
            "Mean duration of the slowest fraction of the configured window of recent recorded ticks, in seconds."
        );
        describe_histogram!(
            WORLD_TICK_DURATION,
            "World simulation tick work time in seconds."
        );
        describe_histogram!(
            SUBSYSTEM_TICK_DURATION,
            "Tick work time for a subsystem per world invocation, in seconds."
        );

        Self {
            work: histogram!("pumpkin_tick_duration_seconds"),
            interval: histogram!("pumpkin_tick_interval_seconds"),
            delay: histogram!("pumpkin_tick_scheduling_delay_seconds"),
            jitter: histogram!("pumpkin_tick_jitter_seconds"),
            idle: histogram!("pumpkin_tick_idle_seconds"),
            budget: gauge!("pumpkin_tick_budget_seconds"),
            worst_percent: gauge!(TAIL_AVERAGE, "tail" => "1%"),
            worst_tenth: gauge!(TAIL_AVERAGE, "tail" => "0.1%"),
            tail_window,
            recent: VecDeque::with_capacity(tail_window),
            ranked: Vec::with_capacity(tail_window),
            worlds: HashMap::new(),
            world_series: 0,
            other_worlds: histogram!(WORLD_TICK_DURATION, "world" => "other", "dimension" => ""),
            subsystems: SUBSYSTEMS
                .map(|name| histogram!(SUBSYSTEM_TICK_DURATION, "subsystem" => name)),
        }
    }

    pub(super) fn collect(&mut self, metrics: &TickMetrics, budget: i64) {
        self.budget.set(Duration::from_nanos(budget as u64));
        let queued = metrics.samples.len();
        for _ in 0..queued {
            let Some(sample) = metrics.samples.pop() else {
                break;
            };
            self.work.record(sample.work);
            for (histogram, value) in [
                (&self.interval, sample.interval),
                (&self.delay, sample.delay),
                (&self.jitter, sample.jitter),
                (&self.idle, sample.idle),
            ] {
                if let Some(value) = value {
                    histogram.record(value);
                }
            }
            if self.recent.len() == self.tail_window {
                self.recent.pop_front();
            }
            self.recent.push_back(sample.work);
        }
        if queued > 0 {
            self.ranked.clear();
            self.ranked.extend(self.recent.iter().copied());
            self.ranked.sort_unstable();
            self.worst_percent.set(tail_mean(&self.ranked, 100));
            self.worst_tenth.set(tail_mean(&self.ranked, 1000));
        }
        for _ in 0..metrics.world_samples.len() {
            let Some(sample) = metrics.world_samples.pop() else {
                break;
            };
            let world = sample.world.get_world_name();
            let dimension = sample.world.dimension.minecraft_name;
            self.world_histogram(world, dimension).record(sample.work);
            for (histogram, phase) in self.subsystems.iter().zip(sample.phases) {
                histogram.record(phase);
            }
        }
    }

    fn world_histogram(&mut self, world: &str, dimension: &'static str) -> &Histogram {
        if self.world_series < MAX_WORLD_SERIES
            && !self
                .worlds
                .get(world)
                .is_some_and(|dimensions| dimensions.contains_key(dimension))
        {
            self.worlds.entry(world.to_owned()).or_default().insert(
                dimension,
                histogram!(WORLD_TICK_DURATION, "world" => world.to_owned(), "dimension" => dimension),
            );
            self.world_series += 1;
        }
        self.worlds
            .get(world)
            .and_then(|dimensions| dimensions.get(dimension))
            .unwrap_or(&self.other_worlds)
    }
}

fn tail_mean(sorted: &[Duration], inverse_fraction: usize) -> f64 {
    let count = sorted.len().div_ceil(inverse_fraction);
    let tail = &sorted[sorted.len() - count..];
    tail.iter().map(Duration::as_secs_f64).sum::<f64>() / count as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheduled_wait_and_catch_up_have_distinct_timing() {
        let previous = PreviousTick {
            started_at: 0,
            wait_started_at: 4_000_000,
            deadline: 50_000_000,
            period: 50_000_000,
        };
        let woke_late = TickSample::new(
            5_000_000,
            53_000_000,
            50_000_000,
            50_000_000,
            Some(&previous),
        );
        assert_eq!(woke_late.interval, Some(Duration::from_millis(53)));
        assert_eq!(woke_late.delay, Some(Duration::from_millis(3)));
        assert_eq!(woke_late.jitter, Some(Duration::from_millis(3)));
        assert_eq!(woke_late.idle, Some(Duration::from_millis(49)));
        assert!(!woke_late.catch_up);

        let previous = PreviousTick {
            wait_started_at: 63_000_000,
            ..previous
        };
        let caught_up = TickSample::new(
            4_000_000,
            63_000_000,
            50_000_000,
            50_000_000,
            Some(&previous),
        );
        assert!(caught_up.catch_up);
        assert_eq!(caught_up.idle, Some(Duration::ZERO));

        let sprint = TickSample::new(4_000_000, 63_000_000, 50_000_000, 0, Some(&previous));
        assert_eq!(sprint.interval, Some(Duration::from_millis(63)));
        assert_eq!(sprint.delay, None);
        assert_eq!(sprint.jitter, None);
        assert!(!sprint.catch_up);
    }

    #[test]
    fn overflow_keeps_extrema_catch_ups_and_strict_overrun_streaks_exact() {
        let recorder = super::super::exporter_builder().unwrap().build_recorder();
        let (metrics, mut collector) = metrics::with_local_recorder(&recorder, || {
            (TickMetrics::register(2), TickCollector::register(2))
        });
        for (millis, catch_up) in [(50, false), (51, true), (55, true), (49, false)] {
            metrics.record(TickSample {
                work: Duration::from_millis(millis),
                catch_up,
                ..TickSample::default()
            });
            if millis == 55 {
                assert!(
                    recorder
                        .handle()
                        .render()
                        .contains("pumpkin_tick_consecutive_overruns 2\n")
                );
            }
        }
        collector.collect(&metrics, 50_000_000);
        let scrape = recorder.handle().render();
        assert!(scrape.contains("pumpkin_ticks_total 4\n"));
        assert!(scrape.contains("pumpkin_tick_overruns_total 2\n"));
        assert!(scrape.contains("pumpkin_tick_consecutive_overruns 0\n"));
        assert!(scrape.contains("pumpkin_tick_catchups_total 2\n"));
        assert!(scrape.contains("pumpkin_tick_duration_min_seconds 0.049\n"));
        assert!(scrape.contains("pumpkin_tick_duration_max_seconds 0.055\n"));
        assert!(scrape.contains("pumpkin_tick_samples_dropped_total 2\n"));
        assert!(scrape.contains("pumpkin_tick_duration_seconds_bucket{le=\"0.05\"} 1\n"));
        assert!(scrape.contains("pumpkin_tick_duration_seconds_count 2\n"));
        assert!(scrape.contains("pumpkin_tick_budget_seconds 0.05\n"));
    }

    #[test]
    fn tail_means_include_the_required_slowest_ticks() {
        let work: Vec<_> = (1..=1000).map(Duration::from_millis).collect();
        assert!((tail_mean(&work, 100) - 0.9955).abs() < 1e-9);
        assert!((tail_mean(&work, 1000) - 1.0).abs() < 1e-9);
        assert!((tail_mean(&work[..101], 100) - 0.1005).abs() < 1e-9);
    }

    #[test]
    fn tail_means_use_the_configured_window() {
        let recorder = super::super::exporter_builder().unwrap().build_recorder();
        let (metrics, mut collector) = metrics::with_local_recorder(&recorder, || {
            (TickMetrics::register(3), TickCollector::register(2))
        });
        for seconds in [9, 2, 1] {
            metrics.record(TickSample {
                work: Duration::from_secs(seconds),
                ..TickSample::default()
            });
        }

        collector.collect(&metrics, 50_000_000);
        let scrape = recorder.handle().render();
        assert!(scrape.contains("pumpkin_tick_duration_tail_mean_seconds{tail=\"1%\"} 2\n"));
        assert!(scrape.contains("pumpkin_tick_duration_tail_mean_seconds{tail=\"0.1%\"} 2\n"));
    }

    #[test]
    fn world_series_are_bounded_across_new_dimension_names() {
        let recorder = super::super::exporter_builder().unwrap().build_recorder();
        metrics::with_local_recorder(&recorder, || {
            let mut collector = TickCollector::register(1);
            for index in 0..MAX_WORLD_SERIES {
                collector
                    .world_histogram(&index.to_string(), "minecraft:overworld")
                    .record(Duration::from_millis(5));
            }
            collector
                .world_histogram("0", "minecraft:the_nether")
                .record(Duration::from_millis(5));
            collector
                .world_histogram("0", "minecraft:overworld")
                .record(Duration::from_millis(5));
            assert_eq!(collector.world_series, MAX_WORLD_SERIES);
        });
        let scrape = recorder.handle().render();
        let counts: Vec<_> = scrape
            .lines()
            .filter(|line| line.starts_with("pumpkin_world_tick_duration_seconds_count{"))
            .collect();
        assert_eq!(counts.len(), MAX_WORLD_SERIES + 1);
        assert!(
            counts
                .iter()
                .any(|line| line.contains("world=\"other\"") && line.ends_with(" 1"))
        );
        assert!(
            counts
                .iter()
                .any(|line| line.contains("world=\"0\"") && line.ends_with(" 2"))
        );
        assert!(!scrape.contains("minecraft:the_nether"));
    }
}
