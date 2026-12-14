use std::{
    collections::VecDeque,
    num::NonZeroUsize,
    sync::{Arc, Mutex, OnceLock},
};

use futures::channel::oneshot;

use crate::{RegionContext, SchedulerError};

/// Selects a work queue and its limit on concurrent jobs.
///
/// Compute, generation, and compilation share the background pool. Generation leaves
/// one worker available for other background work; compilation runs one job at a time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CpuWorkClass {
    /// Synchronous gameplay that contributes to a server tick.
    Simulation,
    /// Other CPU work, such as encryption and packet compression.
    Compute,
    /// Chunk generation and lighting, whose backlog must not fill the simulation pool.
    Generation,
    /// Expensive module compilation, limited separately from terrain generation.
    Compilation,
}

impl CpuWorkClass {
    const fn index(self) -> usize {
        match self {
            Self::Simulation => 0,
            Self::Compute => 1,
            Self::Generation => 2,
            Self::Compilation => 3,
        }
    }
}

type Job = Box<dyn FnOnce() + Send + 'static>;

#[derive(Default)]
struct WorkQueues {
    jobs: [VecDeque<Job>; 4],
    running: [usize; 4],
    foreground_dispatches: usize,
    generation_dispatches: usize,
}

struct WorkerPools {
    simulation: rayon::ThreadPool,
    background: rayon::ThreadPool,
    queues: Mutex<WorkQueues>,
    generation_limit: usize,
}

impl WorkerPools {
    fn dispatch(self: &Arc<Self>) {
        loop {
            let next = {
                let mut queues = self
                    .queues
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let simulation_ready = !queues.jobs[0].is_empty()
                    && queues.running[0] < self.simulation.current_num_threads();
                let background_ready = queues.running[1..].iter().sum::<usize>()
                    < self.background.current_num_threads();
                let generation_ready = background_ready
                    && !queues.jobs[2].is_empty()
                    && queues.running[2] < self.generation_limit;
                let compilation_ready =
                    background_ready && !queues.jobs[3].is_empty() && queues.running[3] == 0;
                let background = if compilation_ready
                    && (!generation_ready || queues.generation_dispatches >= 8)
                {
                    Some(3)
                } else if generation_ready {
                    Some(2)
                } else if compilation_ready {
                    Some(3)
                } else {
                    None
                };
                let class = if simulation_ready {
                    0
                } else if let Some(class) = background.filter(|_| queues.foreground_dispatches >= 8)
                {
                    class
                } else if background_ready && !queues.jobs[1].is_empty() {
                    1
                } else if let Some(class) = background {
                    class
                } else {
                    return;
                };
                let Some(job) = queues.jobs[class].pop_front() else {
                    return;
                };
                queues.running[class] += 1;
                if class == 3 {
                    queues.generation_dispatches = 0;
                } else if class == 2 {
                    queues.generation_dispatches = queues.generation_dispatches.saturating_add(1);
                }
                if class >= 2 {
                    queues.foreground_dispatches = 0;
                } else {
                    queues.foreground_dispatches = queues.foreground_dispatches.saturating_add(1);
                }
                (class, job)
            };
            let pools = self.clone();
            let workers = if next.0 == 0 {
                &self.simulation
            } else {
                &self.background
            };
            workers.spawn_fifo(move || {
                let _finished = RunningJobGuard {
                    pools,
                    class: next.0,
                };
                (next.1)();
            });
        }
    }
}

struct RunningJobGuard {
    pools: Arc<WorkerPools>,
    class: usize,
}

impl Drop for RunningJobGuard {
    fn drop(&mut self) {
        self.pools
            .queues
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .running[self.class] -= 1;
        self.pools.dispatch();
    }
}

static CPU_WORKERS: OnceLock<Result<Arc<WorkerPools>, String>> = OnceLock::new();

/// Runs synchronous jobs on the CPU worker pools.
///
/// Limits apply to running jobs; queued jobs still hold their input data in memory.
///
/// Callers must limit that memory use and keep any required region locks until the job
/// finishes. Copying a region context to a worker does not acquire or keep those locks.
#[derive(Clone)]
pub struct CpuExecutor {
    pools: Arc<WorkerPools>,
    class: CpuWorkClass,
}

impl CpuExecutor {
    pub fn shared(class: CpuWorkClass) -> Result<Self, SchedulerError> {
        let pools = CPU_WORKERS
            .get_or_init(|| {
                let threads = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
                Self::build(threads).map_err(|err| err.to_string())
            })
            .as_ref()
            .map_err(|err| SchedulerError::Backend(err.clone()))?;
        Ok(Self {
            pools: pools.clone(),
            class,
        })
    }

    fn build(threads: usize) -> Result<Arc<WorkerPools>, rayon::ThreadPoolBuildError> {
        // Synchronous gameplay can wait for background results. Keep at least one
        // simulation worker and two background workers, including on small machines.
        let background_threads = (threads / 3).max(2);
        let simulation_threads = threads.saturating_sub(background_threads).max(1);
        Ok(Arc::new(WorkerPools {
            simulation: rayon::ThreadPoolBuilder::new()
                .num_threads(simulation_threads)
                .thread_name(|index| format!("Simulation-{index}"))
                .build()?,
            background: rayon::ThreadPoolBuilder::new()
                .num_threads(background_threads)
                .thread_name(|index| format!("Compute-{index}"))
                .panic_handler(|payload| {
                    let message = payload
                        .downcast_ref::<&str>()
                        .copied()
                        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                        .unwrap_or("unknown panic");
                    tracing::error!("CPU job panicked: {message}");
                })
                .build()?,
            queues: Mutex::new(WorkQueues::default()),
            generation_limit: background_threads - 1,
        }))
    }

    /// Queues a job whose caller has already checked its memory limits and region access.
    pub fn spawn(&self, job: impl FnOnce() + Send + 'static) {
        let region = RegionContext::current();
        self.pools
            .queues
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .jobs[self.class.index()]
        .push_back(Box::new(move || RegionContext::with_optional(region, job)));
        self.pools.dispatch();
    }

    /// Runs worker-local maintenance once on every thread in this executor's pool.
    ///
    /// A normal queued job may keep using the same worker. This reaches every worker's
    /// local caches and runs without access to any gameplay region.
    pub fn spawn_broadcast(&self, job: impl Fn() + Send + Sync + 'static) {
        let pool = match self.class {
            CpuWorkClass::Simulation => &self.pools.simulation,
            CpuWorkClass::Compute | CpuWorkClass::Generation | CpuWorkClass::Compilation => {
                &self.pools.background
            }
        };
        pool.spawn_broadcast(move |_| RegionContext::with_optional(None, &job));
    }

    /// Waits for a queued CPU job without occupying the async caller's worker.
    /// Dropping this future discards the result; it does not cancel a queued or running job.
    pub async fn run<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, SchedulerError> {
        let (send, receive) = oneshot::channel();
        self.spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))
                .map_err(|_| SchedulerError::Backend("CPU job panicked".into()));
            let _ = send.send(result);
        });
        receive.await.map_err(|_| SchedulerError::Stopped)?
    }

    /// Runs a synchronous simulation entry point on the simulation workers.
    /// It must not be called by a background job waiting for simulation work.
    pub fn install<T: Send>(&self, job: impl FnOnce() -> T + Send) -> T {
        assert_eq!(self.class, CpuWorkClass::Simulation);
        let region = RegionContext::current();
        self.pools
            .simulation
            .install(move || RegionContext::with_optional(region, job))
    }

    #[must_use]
    pub fn current_num_threads(&self) -> usize {
        match self.class {
            CpuWorkClass::Simulation => self.pools.simulation.current_num_threads(),
            CpuWorkClass::Compute | CpuWorkClass::Generation | CpuWorkClass::Compilation => {
                self.pools.background.current_num_threads()
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    #[tokio::test]
    async fn cpu_jobs_keep_the_operation_context_without_leaking_it_to_later_jobs() {
        use crate::{RegionDomainId, RegionOwner, RegionRoute};
        let pools = CpuExecutor::build(1).unwrap();
        let background = CpuExecutor {
            pools: pools.clone(),
            class: CpuWorkClass::Compute,
        };
        let simulation = CpuExecutor {
            pools,
            class: CpuWorkClass::Simulation,
        };
        let route = RegionRoute {
            id: RegionDomainId::new(42),
            generation: 1,
        };
        let owner = RegionOwner::new(route, 0u32);
        let session = owner.begin(route).await.unwrap();
        let context = session.context();
        let target = owner.clone();
        context
            .clone()
            .scope(background.run(move || {
                target
                    .step_in(&RegionContext::current().unwrap(), None, |state, _| {
                        *state += 1;
                    })
                    .unwrap();
            }))
            .await
            .unwrap();
        context.with(|| {
            simulation.install(|| {
                owner
                    .step_in(&RegionContext::current().unwrap(), None, |state, _| {
                        *state += 1;
                    })
                    .unwrap();
            });
        });
        assert_eq!(session.step(None, |state, _| *state).unwrap(), 2);
        background
            .run(|| assert!(RegionContext::current().is_none()))
            .await
            .unwrap();
        simulation.install(|| assert!(RegionContext::current().is_none()));
        assert!(RegionContext::current().is_none());
    }

    #[test]
    fn generation_backlog_leaves_workers_for_foreground_jobs() {
        let pools = CpuExecutor::build(2).unwrap();
        let generation = CpuExecutor {
            pools: pools.clone(),
            class: CpuWorkClass::Generation,
        };
        let compute = CpuExecutor {
            pools,
            class: CpuWorkClass::Compute,
        };
        let (started, ready) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        generation.spawn(move || {
            started.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
        });
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        let (background_done, background_result) = mpsc::channel();
        generation.spawn(move || {
            background_done.send(()).unwrap();
        });
        let (foreground_done, foreground_result) = mpsc::channel();
        compute.spawn(move || {
            foreground_done.send(()).unwrap();
        });
        let foreground = foreground_result.recv_timeout(Duration::from_secs(5));
        let background_waited = background_result.try_recv().is_err();
        release.send(()).unwrap();
        foreground.unwrap();
        assert!(background_waited);
        background_result
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
    }

    #[tokio::test]
    async fn panic_releases_the_worker_and_reports_failure() {
        let executor = CpuExecutor {
            pools: CpuExecutor::build(1).unwrap(),
            class: CpuWorkClass::Generation,
        };
        assert!(executor.run(|| panic!("failed calculation")).await.is_err());
        assert_eq!(executor.run(|| 42).await.unwrap(), 42);
    }

    #[test]
    fn synchronous_simulation_can_wait_for_background_work_on_a_small_machine() {
        let pools = CpuExecutor::build(1).unwrap();
        let simulation = CpuExecutor {
            pools: pools.clone(),
            class: CpuWorkClass::Simulation,
        };
        let generation = CpuExecutor {
            pools,
            class: CpuWorkClass::Generation,
        };
        let value = simulation.install(|| {
            let (send, receive) = mpsc::channel();
            generation.spawn(move || {
                send.send(42).unwrap();
            });
            receive.recv_timeout(Duration::from_secs(5)).unwrap()
        });
        assert_eq!(value, 42);
    }

    #[test]
    fn compilation_backlog_does_not_fill_generation_workers() {
        let pools = CpuExecutor::build(6).unwrap();
        let compilation = CpuExecutor {
            pools: pools.clone(),
            class: CpuWorkClass::Compilation,
        };
        let generation = CpuExecutor {
            pools,
            class: CpuWorkClass::Generation,
        };
        let (started, ready) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        compilation.spawn(move || {
            started.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
        });
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        let (compiled, compiled_result) = mpsc::channel();
        compilation.spawn(move || {
            compiled.send(()).unwrap();
        });
        let (generated, generated_result) = mpsc::channel();
        generation.spawn(move || {
            generated.send(()).unwrap();
        });
        let result = generated_result.recv_timeout(Duration::from_secs(5));
        let compilation_waited = compiled_result.try_recv().is_err();
        release.send(()).unwrap();
        result.unwrap();
        assert!(compilation_waited);
        compiled_result
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
    }
}
