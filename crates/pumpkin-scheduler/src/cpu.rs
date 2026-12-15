//! Runs simulation and background jobs on separate Rayon pools.
//!
//! A simulation worker may need a chunk before it can finish a tick. If all
//! workers waited for chunks on the same pool that generates them, no worker
//! would be available to finish generation. The background pool lets those
//! jobs make progress even while the simulation pool is busy.
//!
//! # Sharing CPU time
//!
//! A simulation job may divide its work among all simulation workers. While
//! such a job is running, the dispatcher limits how many new background jobs
//! can start. If the only simulation jobs use one worker each, background work
//! can use the remaining capacity. Jobs already running finish normally.
//!
//! Generation and compilation leave room for compute jobs such as packet
//! compression. Only one compilation runs at a time, so a queue of modules
//! waiting to compile cannot occupy every generation worker.

use std::{
    collections::VecDeque,
    num::NonZeroUsize,
    sync::{Arc, Mutex, OnceLock},
};

use futures::channel::oneshot;

use crate::{RegionContext, SchedulerError};

const MIN_BACKGROUND_WORKERS: usize = 2;

/// Selects a job queue and the worker pool that serves it.
///
/// [`Simulation`](Self::Simulation) has a dedicated pool. The other classes
/// share a background pool with separate queues so a large batch of chunks
/// does not put every packet compression job at the end of the batch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CpuWorkClass {
    /// Synchronous gameplay that contributes to a server tick.
    Simulation,
    /// Other CPU work, such as encryption and packet compression.
    Compute,
    /// Chunk generation and lighting, leaving capacity for other background work.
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

struct Job {
    work: Box<dyn FnOnce() + Send + 'static>,
    single_threaded: bool,
}

#[derive(Default)]
struct WorkQueues {
    jobs: [VecDeque<Job>; 4],
    running: [usize; 4],
    single_threaded_simulations: usize,
    foreground_dispatches: usize,
    generation_dispatches: usize,
}

struct WorkerPools {
    simulation: rayon::ThreadPool,
    background: rayon::ThreadPool,
    queues: Mutex<WorkQueues>,
    background_reserve: usize,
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
                // A simulation job can use the whole pool through nested Rayon work.
                let background_limit = if queues.running[0] == queues.single_threaded_simulations
                    && queues.jobs[0].is_empty()
                {
                    self.background.current_num_threads() - queues.single_threaded_simulations
                } else {
                    self.background_reserve
                };
                let background_running = queues.running[1..].iter().sum::<usize>();
                // Keep a compute slot free even when generation and compilation overlap.
                let compute_slot = usize::from(queues.running[1] == 0);
                let background_ready = background_running < background_limit - compute_slot;
                let compute_ready = background_running < self.background.current_num_threads()
                    && (background_running < background_limit || queues.running[1] == 0);
                let generation_ready = background_ready && !queues.jobs[2].is_empty();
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
                } else if compute_ready && !queues.jobs[1].is_empty() {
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
                queues.single_threaded_simulations += usize::from(job.single_threaded);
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
                    single_threaded: next.1.single_threaded,
                };
                (next.1.work)();
            });
        }
    }
}

struct RunningJobGuard {
    pools: Arc<WorkerPools>,
    class: usize,
    single_threaded: bool,
}

impl Drop for RunningJobGuard {
    fn drop(&mut self) {
        let mut queues = self
            .pools
            .queues
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        queues.running[self.class] -= 1;
        queues.single_threaded_simulations -= usize::from(self.single_threaded);
        drop(queues);
        self.pools.dispatch();
    }
}

static CPU_WORKERS: OnceLock<Result<Arc<WorkerPools>, String>> = OnceLock::new();

/// Submits synchronous jobs to the shared Rayon pools.
///
/// Choose a [`CpuWorkClass`] with [`shared`](Self::shared). A simulation job
/// submitted with [`run`](Self::run) can use the entire simulation pool. For
/// work such as draining a lighting queue on one worker, use
/// [`run_single_threaded`](Self::run_single_threaded) so generation can use
/// the remaining CPU time.
///
/// # Region access and cancellation
///
/// Queued jobs retain their inputs. The caller must bound the memory they hold.
/// A job inherits the caller's [`RegionContext`], but copying the context does
/// not keep a region reserved. A job that accesses live state must keep its
/// reservation until the worker finishes, even if the caller is cancelled.
/// Use [`RegionOwner::run_on`](crate::RegionOwner::run_on) for that case.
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
        // Even the smallest pool needs room for generation and a compute job.
        let background_reserve = (threads / 3).max(MIN_BACKGROUND_WORKERS);
        let simulation_threads = threads.saturating_sub(background_reserve).max(1);
        let background_threads = simulation_threads + background_reserve;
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
            background_reserve,
        }))
    }

    /// Queues a job whose caller has already checked its memory limits and region access.
    pub fn spawn(&self, job: impl FnOnce() + Send + 'static) {
        self.enqueue(job, false);
    }

    fn enqueue(&self, job: impl FnOnce() + Send + 'static, single_threaded: bool) {
        let region = RegionContext::current();
        self.pools
            .queues
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .jobs[self.class.index()]
        .push_back(Job {
            work: Box::new(move || RegionContext::with_optional(region, job)),
            single_threaded,
        });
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

    /// Queues a job and waits for its result without blocking the calling worker.
    ///
    /// Once the job is queued, dropping the future discards the result. The
    /// worker still runs the job to completion.
    pub async fn run<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, SchedulerError> {
        self.run_job(job, false).await
    }

    /// Runs a simulation job that uses only one worker. The job must not start
    /// additional Rayon work because generation can use the other cores.
    ///
    /// # Panics
    ///
    /// Panics if called on an executor other than `CpuWorkClass::Simulation`.
    pub async fn run_single_threaded<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, SchedulerError> {
        assert_eq!(self.class, CpuWorkClass::Simulation);
        self.run_job(job, true).await
    }

    async fn run_job<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> T + Send + 'static,
        single_threaded: bool,
    ) -> Result<T, SchedulerError> {
        let (send, receive) = oneshot::channel();
        self.enqueue(
            move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))
                    .map_err(|_| SchedulerError::Backend("CPU job panicked".into()));
                let _ = send.send(result);
            },
            single_threaded,
        );
        receive.await.map_err(|_| SchedulerError::Stopped)?
    }

    /// Runs a job on the simulation pool and blocks the caller until it returns.
    ///
    /// A background worker must not wait here if the simulation can in turn
    /// depend on that worker's result.
    ///
    /// # Panics
    ///
    /// Panics if called on an executor other than [`CpuWorkClass::Simulation`].
    pub fn install<T: Send>(&self, job: impl FnOnce() -> T + Send) -> T {
        assert_eq!(self.class, CpuWorkClass::Simulation);
        let region = RegionContext::current();
        let pools = &self.pools;
        let track_job = pools.simulation.current_thread_index().is_none();
        pools.simulation.install(move || {
            // Reentry already occupies a simulation slot on this worker.
            let _finished = track_job.then(|| {
                pools
                    .queues
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .running[0] += 1;
                RunningJobGuard {
                    pools: pools.clone(),
                    class: 0,
                    single_threaded: false,
                }
            });
            RegionContext::with_optional(region, job)
        })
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

    #[tokio::test]
    async fn single_threaded_simulation_leaves_capacity_for_generation() {
        let pools = CpuExecutor::build(6).unwrap();
        let simulation = CpuExecutor {
            pools: pools.clone(),
            class: CpuWorkClass::Simulation,
        };
        let generation = CpuExecutor {
            pools,
            class: CpuWorkClass::Generation,
        };
        simulation
            .run_single_threaded(move || {
                let (started, ready) = mpsc::channel();
                let mut releases: Vec<mpsc::Sender<()>> = Vec::new();
                for _ in 0..5 {
                    let (release, wait) = mpsc::channel();
                    releases.push(release);
                    let started = started.clone();
                    generation.spawn(move || {
                        let _ = started.send(());
                        let _ = wait.recv_timeout(Duration::from_secs(10));
                    });
                }
                for _ in 0..4 {
                    ready.recv_timeout(Duration::from_secs(5)).unwrap();
                }
                let queues = generation.pools.queues.lock().unwrap();
                assert_eq!(queues.running[2], 4);
                assert_eq!(queues.jobs[2].len(), 1);
                drop(queues);
                for release in releases {
                    release.send(()).unwrap();
                }
            })
            .await
            .unwrap();
    }

    #[test]
    fn generation_uses_idle_capacity_and_returns_it_to_foreground_work() {
        let pools = CpuExecutor::build(6).unwrap();
        let executor = |class| CpuExecutor {
            pools: pools.clone(),
            class,
        };
        let generation = executor(CpuWorkClass::Generation);
        let simulation = executor(CpuWorkClass::Simulation);
        let compute = executor(CpuWorkClass::Compute);
        let (started, ready) = mpsc::channel();
        let block = |executor: &CpuExecutor| {
            let (release, wait) = mpsc::channel();
            let started = started.clone();
            executor.spawn(move || {
                started.send(()).unwrap();
                let _ = wait.recv_timeout(Duration::from_secs(10));
            });
            release
        };
        let mut generators: Vec<_> = (0..5).map(|_| block(&generation)).collect();
        for _ in 0..5 {
            ready.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        let (sent, received) = mpsc::channel();
        compute.spawn(move || sent.send(()).unwrap());
        received.recv_timeout(Duration::from_secs(5)).unwrap();

        // One simulation entry can occupy its entire pool through nested Rayon work.
        let (simulations, waits): (Vec<_>, Vec<_>) = (0..4).map(|_| mpsc::channel()).unzip();
        let started = started.clone();
        simulation.spawn(move || {
            rayon::scope(|scope| {
                for wait in waits {
                    let started = started.clone();
                    scope.spawn(move |_| {
                        started.send(()).unwrap();
                        let _ = wait.recv_timeout(Duration::from_secs(10));
                    });
                }
            });
        });
        for _ in 0..4 {
            ready.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        let (generated, generated_result) = mpsc::channel();
        generation.spawn(move || generated.send(()).unwrap());
        let (foreground, foreground_result) = mpsc::channel();
        let (release_foreground, wait_foreground) = mpsc::channel();
        compute.spawn(move || {
            foreground.send(()).unwrap();
            let _ = wait_foreground.recv_timeout(Duration::from_secs(10));
        });
        foreground_result
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        for _ in 0..4 {
            generators.pop().unwrap().send(()).unwrap();
        }
        let generation_waited = generated_result.try_recv().is_err();
        for release in simulations {
            release.send(()).unwrap();
        }
        let generated = generated_result.recv_timeout(Duration::from_secs(5));
        for release in generators {
            release.send(()).unwrap();
        }
        release_foreground.send(()).unwrap();
        assert!(generation_waited);
        generated.unwrap();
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
