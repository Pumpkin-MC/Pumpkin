//! Runs simulation, chunk generation and compute jobs on separate Rayon pools.
//!
//! A simulation worker may need a chunk before it can finish a tick. If all
//! workers waited for chunks on the same pool that generates them, no worker
//! would be available to finish generation.
//!
//! # Sharing CPU time
//!
//! A simulation job may divide its work among all simulation workers. While
//! such a job is running, the dispatcher limits how many new background jobs
//! can start. If the only simulation jobs use one worker each, background work
//! can use the remaining capacity. Jobs already running finish normally.
//!
//! Generation and compute share a limit, but each pool can start its first
//! job even when the other fills the limit. A single chunk generator can
//! use every worker in its pool through a parallel iterator. Packet
//! compression must still be able to run while those workers are busy.

use std::{
    cell::Cell,
    collections::VecDeque,
    num::NonZeroUsize,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
};

use futures::channel::oneshot;

use crate::{RegionContext, SchedulerError};

const MIN_BACKGROUND_WORKERS: usize = 2;

/// Selects a job queue and the worker pool that serves it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CpuWorkClass {
    /// Synchronous gameplay that contributes to a server tick.
    Simulation,
    /// Other CPU work, such as encryption and packet compression.
    Compute,
    /// Chunk generation and lighting, leaving capacity for other background work.
    Generation,
}

impl CpuWorkClass {
    // A fixed wait order prevents deadlocks between pools.
    fn check_wait(self, target: Self) -> Result<(), SchedulerError> {
        match (self, target) {
            (Self::Compute, Self::Simulation | Self::Generation)
            | (Self::Simulation, Self::Generation) => Ok(()),
            _ => Err(SchedulerError::Backend(format!(
                "a {self:?} worker cannot wait on the {target:?} queue"
            ))),
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Simulation => 0,
            Self::Compute => 1,
            Self::Generation => 2,
        }
    }
}

struct Job {
    work: Box<dyn FnOnce() + Send + 'static>,
    single_threaded: bool,
}

#[derive(Default)]
struct WorkQueues {
    jobs: [VecDeque<Job>; 3],
    running: [usize; 3],
    single_threaded_simulations: usize,
    foreground_dispatches: usize,
}

struct WorkerPools {
    simulation: rayon::ThreadPool,
    compute: rayon::ThreadPool,
    generation: rayon::ThreadPool,
    queues: Mutex<WorkQueues>,
    background_reserve: usize,
}

impl WorkerPools {
    const fn pool(&self, class: CpuWorkClass) -> &rayon::ThreadPool {
        match class {
            CpuWorkClass::Simulation => &self.simulation,
            CpuWorkClass::Compute => &self.compute,
            CpuWorkClass::Generation => &self.generation,
        }
    }

    fn reserve_install(self: &Arc<Self>) -> RunningJobGuard {
        // An unrelated simulation may need the last generation slot to finish.
        assert!(
            self.generation.current_thread_index().is_none(),
            "generation workers cannot block on simulation"
        );
        self.queues
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .running[0] += 1;
        RunningJobGuard {
            pools: self.clone(),
            class: 0,
            single_threaded: false,
        }
    }

    fn next_job(&self, queues: &mut WorkQueues) -> Option<(CpuWorkClass, Job)> {
        let simulation_ready =
            !queues.jobs[0].is_empty() && queues.running[0] < self.simulation.current_num_threads();
        // A simulation job can use the whole pool through nested Rayon work.
        let background_limit = if queues.running[0] == queues.single_threaded_simulations
            && queues.jobs[0].is_empty()
        {
            self.compute
                .current_num_threads()
                .saturating_sub(queues.single_threaded_simulations)
                .max(self.background_reserve)
        } else {
            self.background_reserve
        };
        let background_running = queues.running[1..].iter().sum::<usize>();
        // Compute jobs can block in install() on simulations that need generation.
        // Let either idle pool start one job even if the other has filled the limit.
        let compute_ready = queues.running[1] == 0 || background_running < background_limit;
        let generation_ready = (queues.running[2] == 0 || background_running < background_limit)
            && queues.running[2] < background_limit - 1
            && !queues.jobs[2].is_empty();
        let class = if simulation_ready {
            CpuWorkClass::Simulation
        } else if generation_ready && queues.foreground_dispatches >= 8 {
            CpuWorkClass::Generation
        } else if compute_ready && !queues.jobs[1].is_empty() {
            CpuWorkClass::Compute
        } else if generation_ready {
            CpuWorkClass::Generation
        } else {
            return None;
        };
        let job = queues.jobs[class.index()].pop_front()?;
        queues.running[class.index()] += 1;
        queues.single_threaded_simulations += usize::from(job.single_threaded);
        if class == CpuWorkClass::Generation {
            queues.foreground_dispatches = 0;
        } else {
            queues.foreground_dispatches = queues.foreground_dispatches.saturating_add(1);
        }
        Some((class, job))
    }

    fn dispatch(self: &Arc<Self>, mut queues: MutexGuard<'_, WorkQueues>) {
        let Some(first) = self.next_job(&mut queues) else {
            return;
        };
        // A simulation finishing can free several workers for generation.
        // Reserve their slots together, then release the lock before waking Rayon.
        let mut additional = Vec::new();
        while let Some(job) = self.next_job(&mut queues) {
            additional.push(job);
        }
        drop(queues);
        for (class, job) in std::iter::once(first).chain(additional) {
            let pools = self.clone();
            self.pool(class).spawn_fifo(move || {
                let _finished = RunningJobGuard {
                    pools,
                    class: class.index(),
                    single_threaded: job.single_threaded,
                };
                (job.work)();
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
        self.pools.dispatch(queues);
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

thread_local! {
    static CPU_WORKER: Cell<Option<CpuWorkClass>> = const { Cell::new(None) };
}

impl CpuExecutor {
    /// Returns the scheduler pool for this thread, if any.
    #[must_use]
    pub fn current_worker() -> Option<CpuWorkClass> {
        CPU_WORKER.get()
    }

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
        // Even on a single core, generation and compute must both make progress.
        let background_reserve = (threads / 3).max(MIN_BACKGROUND_WORKERS);
        // Let simulation use all available cores when background pools are idle.
        // `WorkQueues` still reserves `background_reserve` slots so generation
        // and compute always make progress alongside simulation.
        let simulation_threads = threads.max(1);
        let background_threads = threads.max(1 + background_reserve);
        // Rayon aborts on a detached panic unless the pool handles it.
        let log_worker_panic = |payload: Box<dyn std::any::Any + Send>| {
            let message = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                .unwrap_or("unknown panic");
            tracing::error!("CPU job panicked: {message}");
        };
        let pool = |class| {
            rayon::ThreadPoolBuilder::new().start_handler(move |_| CPU_WORKER.set(Some(class)))
        };
        Ok(Arc::new(WorkerPools {
            simulation: pool(CpuWorkClass::Simulation)
                .num_threads(simulation_threads)
                .thread_name(|index| format!("Simulation-{index}"))
                .panic_handler(log_worker_panic)
                .build()?,
            compute: pool(CpuWorkClass::Compute)
                .num_threads(background_threads)
                .thread_name(|index| format!("Compute-{index}"))
                .panic_handler(log_worker_panic)
                .build()?,
            generation: pool(CpuWorkClass::Generation)
                .num_threads(background_threads - 1)
                .thread_name(|index| format!("Generation-{index}"))
                .panic_handler(log_worker_panic)
                .build()?,
            queues: Mutex::new(WorkQueues::default()),
            background_reserve,
        }))
    }

    /// Queues a job whose caller has already checked its memory limits and region access.
    ///
    /// A background job holds its slot until it returns. Use nested Rayon work
    /// for dependent steps instead of waiting for another job on the same queue.
    pub fn spawn(&self, job: impl FnOnce() + Send + 'static) {
        self.enqueue(job, false);
    }

    fn enqueue(&self, job: impl FnOnce() + Send + 'static, single_threaded: bool) {
        let region = RegionContext::current();
        let job = Job {
            work: Box::new(move || RegionContext::with_optional(region, job)),
            single_threaded,
        };
        let mut queues = self
            .pools
            .queues
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        queues.jobs[self.class.index()].push_back(job);
        self.pools.dispatch(queues);
    }

    /// Runs worker-local maintenance once on every thread in this executor's pool.
    ///
    /// A normal queued job may keep using the same worker. This reaches every worker's
    /// local caches and runs without access to any gameplay region.
    pub fn spawn_broadcast(&self, job: impl Fn() + Send + Sync + 'static) {
        let pool = self.pools.pool(self.class);
        pool.spawn_broadcast(move |_| RegionContext::with_optional(None, &job));
    }

    /// Queues a job and waits for its result without blocking the calling worker.
    ///
    /// Once the job is queued, dropping the future discards the result. The
    /// worker still runs the job to completion. Compute workers can wait on
    /// simulation or generation. Simulation workers can wait only on generation.
    /// Use nested Rayon work for parallelism within the same pool.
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
        if let Some(caller) = RegionContext::waiting_worker() {
            caller.check_wait(self.class)?;
        }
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
    /// A background worker keeps its slot during this call. The simulation
    /// must not wait for another job on that worker's queue.
    /// Release any region state borrows first. The worker runs the job as
    /// a step of the caller's region operation. If that operation has expired
    /// or a region has stopped, the job is rejected before it starts.
    ///
    /// # Panics
    ///
    /// Panics if called from a generation worker, since simulation can wait for generation.
    /// Panics if called on an executor other than [`CpuWorkClass::Simulation`].
    pub fn install<T: Send>(&self, job: impl FnOnce() -> T + Send) -> Result<T, SchedulerError> {
        assert_eq!(self.class, CpuWorkClass::Simulation);
        let region = RegionContext::current();
        let run = move || match region {
            Some(context) => {
                // Validate after taking the permit and keep shutdown waiting
                // until execute has invalidated the region on panic.
                let mut invocation = None;
                let result = context.execute(|| {
                    invocation = Some(context.retain()?);
                    Ok(job())
                });
                drop(invocation);
                result
            }
            None => Ok(RegionContext::with_optional(None, job)),
        };
        let pools = &self.pools;
        if pools.simulation.current_thread_index().is_some() {
            return run();
        }
        // Reserve capacity before queueing, but let the worker take the caller's permit.
        let slot = pools.reserve_install();
        if let Some(caller) = RegionContext::waiting_worker() {
            caller.check_wait(self.class)?;
        }
        RegionContext::suspend_execution(|| {
            pools.simulation.install(move || {
                // The caller can still be running stolen work when this job finishes.
                let _finished = slot;
                run()
            })
        })
    }

    #[must_use]
    pub fn current_num_threads(&self) -> usize {
        self.pools.pool(self.class).current_num_threads()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn blocking_callback_cannot_wait_for_a_region_queued_on_its_only_worker() {
        use crate::{RegionDomainId, RegionOwner, RegionRoute, RegionScheduler, SchedulerConfig};
        use std::pin::pin;
        use tokio::time::timeout;

        let simulation = CpuExecutor {
            pools: CpuExecutor::build(1).unwrap(),
            class: CpuWorkClass::Simulation,
        };
        let route = |id| RegionRoute {
            id: RegionDomainId::new(id),
            generation: 1,
        };
        let source = RegionOwner::new(route(1), ());
        let target = RegionScheduler::new(
            route(2),
            (),
            SchedulerConfig::new(
                NonZeroUsize::MIN,
                NonZeroUsize::MIN,
                Duration::from_millis(10),
            ),
            NonZeroUsize::new(4096).unwrap(),
        );
        let callback = target.clone();
        let runtime = tokio::runtime::Handle::current();
        let (resume, queued) = mpsc::channel();
        let mut first = pin!(source.run_on(source.route(), &simulation, move |context| {
            queued.recv_timeout(Duration::from_secs(5)).unwrap();
            Ok(RegionContext::suspend_execution(|| {
                runtime
                    .block_on(runtime.spawn(async move {
                        let request = callback.run_sync(0, |_| ());
                        let dispatch = RegionContext::scope_optional(Some(context), request);
                        timeout(Duration::from_secs(2), dispatch).await
                    }))
                    .unwrap()
            }))
        }));
        assert!(futures::poll!(&mut first).is_pending());
        let mut second = pin!(
            target
                .owner()
                .run_on(target.route(), &simulation, |_| Ok(()))
        );
        assert!(futures::poll!(&mut second).is_pending());
        resume.send(()).unwrap();

        let (result, queued) =
            timeout(Duration::from_secs(5), futures::future::join(first, second))
                .await
                .unwrap();
        queued.unwrap();
        assert!(
            matches!(result.unwrap().unwrap(), Err(SchedulerError::RegionBusy { region }) if region == target.route().id)
        );
        assert_eq!(target.run_sync(0, |_| 42).await.unwrap(), 42);
    }

    #[tokio::test]
    async fn reentry_uses_the_worker_blocked_on_the_innermost_callback() {
        use crate::{RegionDomainId, RegionOwner, RegionRoute};
        use futures::FutureExt;

        let simulation = CpuExecutor {
            pools: CpuExecutor::build(1).unwrap(),
            class: CpuWorkClass::Simulation,
        };
        let compute = CpuExecutor {
            pools: simulation.pools.clone(),
            class: CpuWorkClass::Compute,
        };
        let owner = |id| {
            RegionOwner::new(
                RegionRoute {
                    id: RegionDomainId::new(id),
                    generation: 1,
                },
                (),
            )
        };
        let first = owner(1);
        let second = owner(2);
        let original = first.clone();
        let runtime = tokio::runtime::Handle::current();
        let rejected = first
            .run_on(first.route(), &compute, move |_| {
                let nested = simulation.clone();
                let handle = runtime.clone();
                RegionContext::suspend_execution(|| {
                    runtime.block_on(second.run_on(second.route(), &simulation, move |caller| {
                        // Another simulation job would need the worker waiting for this callback.
                        RegionContext::suspend_execution(|| {
                            handle
                                .block_on(handle.spawn(async move {
                                    caller
                                        .scope(original.run(original.route(), |_| async move {
                                            Ok(matches!(
                                                nested.run(|| 42).now_or_never(),
                                                Some(Err(SchedulerError::Backend(_)))
                                            ))
                                        }))
                                        .await
                                }))
                                .unwrap()
                        })
                    }))
                })
            })
            .await
            .unwrap();
        assert!(rejected);
    }

    #[tokio::test]
    async fn a_worker_cannot_wait_for_another_job_in_its_own_queue() {
        use futures::FutureExt;
        let simulation = CpuExecutor {
            pools: CpuExecutor::build(1).unwrap(),
            class: CpuWorkClass::Simulation,
        };
        let nested = simulation.clone();
        let result = simulation
            .run(move || nested.run(|| 42).now_or_never())
            .await
            .unwrap();
        assert!(matches!(result, Some(Err(SchedulerError::Backend(_)))));
        assert_eq!(simulation.run(|| 42).await.unwrap(), 42);
    }

    #[tokio::test]
    async fn cpu_queues_only_wait_in_the_direction_of_generation() {
        use futures::FutureExt;
        let pools = CpuExecutor::build(1).unwrap();
        let executor = |class| CpuExecutor {
            pools: pools.clone(),
            class,
        };
        let simulation = executor(CpuWorkClass::Simulation);
        let compute = executor(CpuWorkClass::Compute);
        let generation = executor(CpuWorkClass::Generation);
        let runtime = tokio::runtime::Handle::current();
        let (blocked, generated) = simulation
            .run(move || {
                let blocked = compute.run(|| 42).now_or_never();
                let generated = runtime.block_on(generation.run(|| 42));
                (blocked, generated)
            })
            .await
            .unwrap();
        assert!(matches!(blocked, Some(Err(SchedulerError::Backend(_)))));
        assert_eq!(generated.unwrap(), 42);
    }

    #[test]
    fn installed_simulation_can_reenter_the_calling_region() {
        use crate::{RegionDomainId, RegionOwner, RegionRoute};

        let simulation = CpuExecutor {
            pools: CpuExecutor::build(1).unwrap(),
            class: CpuWorkClass::Simulation,
        };
        let caller = CpuExecutor {
            pools: simulation.pools.clone(),
            class: CpuWorkClass::Compute,
        };
        let route = RegionRoute {
            id: RegionDomainId::new(42),
            generation: 1,
        };
        let owner = RegionOwner::new(route, ());
        let (send, receive) = mpsc::channel();
        caller.spawn(move || {
            let result = owner.try_run(|_| {
                simulation
                    .install(|| owner.invoke(&RegionContext::current().unwrap(), || 42))
                    .unwrap()
            });
            send.send(result).unwrap();
        });
        let result = receive.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(result, Ok(Some(Ok(42)))), "{result:?}");
    }

    #[tokio::test]
    async fn shutdown_waits_for_installed_jobs_and_rejects_later_installs() {
        use crate::{RegionDomainId, RegionOwner, RegionRoute};
        use futures::FutureExt;

        let simulation = CpuExecutor {
            pools: CpuExecutor::build(1).unwrap(),
            class: CpuWorkClass::Simulation,
        };
        for on_worker in [false, true] {
            let route = RegionRoute {
                id: RegionDomainId::new(42),
                generation: 1,
            };
            let owner = RegionOwner::new(route, ());
            let session = owner.begin(route).await.unwrap();
            let check = || {
                session.context().with(|| {
                    simulation
                        .install(|| {
                            owner.stop();
                            let joined =
                                RegionContext::with_optional(None, || owner.join().now_or_never());
                            assert!(matches!(
                                joined,
                                Some(Err(SchedulerError::RegionBusy { .. }))
                            ));
                            std::thread::scope(|scope| {
                                scope.spawn(|| assert!(owner.join().now_or_never().is_none()));
                            });
                        })
                        .unwrap();
                    assert!(matches!(
                        simulation.install(|| panic!("installed work after shutdown")),
                        Err(SchedulerError::Stopped)
                    ));
                });
            };
            if on_worker {
                simulation.pools.simulation.install(check);
            } else {
                check();
            }
            owner.join().await.unwrap();
        }
    }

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
            simulation
                .install(|| {
                    owner
                        .step_in(&RegionContext::current().unwrap(), None, |state, _| {
                            *state += 1;
                        })
                        .unwrap();
                })
                .unwrap();
        });
        assert_eq!(session.step(None, |state, _| *state).unwrap(), 2);
        background
            .run(|| assert!(RegionContext::current().is_none()))
            .await
            .unwrap();
        simulation
            .install(|| assert!(RegionContext::current().is_none()))
            .unwrap();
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
        // A release only wakes the worker. Wait until all four completions
        // have gone through dispatch before checking the queued generator.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let generation_index = CpuWorkClass::Generation.index();
        loop {
            {
                let queues = pools.queues.lock().unwrap();
                assert_eq!(queues.jobs[generation_index].len(), 1);
                if queues.running[generation_index] == 1 {
                    break;
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "generation workers did not finish"
            );
            std::thread::yield_now();
        }
        for release in simulations {
            release.send(()).unwrap();
        }
        let generated = generated_result.recv_timeout(Duration::from_secs(5));
        for release in generators {
            release.send(()).unwrap();
        }
        release_foreground.send(()).unwrap();
        generated.unwrap();
    }

    fn check_compute_reserve(start: impl FnOnce(&CpuExecutor, Box<dyn Fn() + Send + Sync>)) {
        let pools = CpuExecutor::build(3).unwrap();
        let generation = CpuExecutor {
            pools: pools.clone(),
            class: CpuWorkClass::Generation,
        };
        let compute = CpuExecutor {
            pools,
            class: CpuWorkClass::Compute,
        };
        let (started, ready) = mpsc::channel();
        start(
            &generation,
            Box::new(move || {
                let (release, wait) = mpsc::channel::<()>();
                started.send(release).unwrap();
                let _ = wait.recv_timeout(Duration::from_secs(10));
            }),
        );
        // Keep every generation worker busy until the compute job has run.
        let releases: Vec<_> = (0..generation.current_num_threads())
            .map(|_| ready.recv_timeout(Duration::from_secs(5)).unwrap())
            .collect();
        let (sent, received) = mpsc::channel();
        compute.spawn(move || sent.send(()).unwrap());
        let result = received.recv_timeout(Duration::from_secs(5));
        drop(releases);
        result.unwrap();
    }

    #[test]
    fn nested_generation_leaves_a_worker_for_compute() {
        check_compute_reserve(|generation, work| {
            let workers = generation.current_num_threads();
            generation.spawn(move || {
                rayon::scope(|scope| {
                    for _ in 0..workers {
                        scope.spawn(|_| work());
                    }
                });
            });
        });
    }

    #[test]
    fn generation_broadcast_leaves_a_worker_for_compute() {
        check_compute_reserve(CpuExecutor::spawn_broadcast);
    }

    #[test]
    fn detached_simulation_panic_does_not_stop_the_pool() {
        let simulation = CpuExecutor {
            pools: CpuExecutor::build(1).unwrap(),
            class: CpuWorkClass::Simulation,
        };
        let (sent, received) = mpsc::channel();
        simulation.spawn(|| panic!("detached simulation failed"));
        simulation.spawn(move || sent.send(()).unwrap());
        received.recv_timeout(Duration::from_secs(5)).unwrap();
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
    fn a_queued_install_reserves_background_capacity_before_its_worker_starts() {
        let pools = CpuExecutor::build(4).unwrap();
        let simulation = CpuExecutor {
            pools: pools.clone(),
            class: CpuWorkClass::Simulation,
        };
        let (started, ready) = mpsc::channel();
        simulation.spawn_broadcast(move || {
            let (resume, wait) = mpsc::channel::<()>();
            started.send(resume).unwrap();
            let _ = wait.recv_timeout(Duration::from_secs(10));
        });
        let timeout = Duration::from_secs(5);
        let workers: Vec<_> = (0..simulation.current_num_threads())
            .map(|_| ready.recv_timeout(timeout).unwrap())
            .collect();
        let pending = std::thread::spawn(move || simulation.install(|| ()));
        let deadline = std::time::Instant::now() + timeout;
        while pools.queues.lock().unwrap().running[0] == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "install did not reserve its slot"
            );
            std::thread::yield_now();
        }
        let compute = CpuExecutor {
            pools: pools.clone(),
            class: CpuWorkClass::Compute,
        };
        let holds: Vec<_> = (0..3)
            .map(|_| {
                let (release, wait) = mpsc::channel::<()>();
                compute.spawn(move || {
                    let _ = wait.recv_timeout(Duration::from_secs(10));
                });
                release
            })
            .collect();
        assert_eq!(pools.queues.lock().unwrap().jobs[1].len(), 1);
        drop(workers);
        pending.join().unwrap().unwrap();
        drop(holds);
    }

    #[test]
    fn simulation_progresses_while_the_install_caller_runs_stolen_work() {
        let pools = CpuExecutor::build(1).unwrap();
        let simulation = CpuExecutor {
            pools: pools.clone(),
            class: CpuWorkClass::Simulation,
        };
        let compute = CpuExecutor {
            pools,
            class: CpuWorkClass::Compute,
        };
        let timeout = Duration::from_secs(5);
        // Leave only the install caller free to pick up another compute job.
        let (started, ready) = mpsc::channel();
        compute.spawn_broadcast(move || {
            if rayon::current_thread_index() != Some(0) {
                let (release, wait) = mpsc::channel::<()>();
                started.send(release).unwrap();
                let _ = wait.recv_timeout(Duration::from_secs(10));
            }
        });
        let _holds: Vec<_> = (1..compute.current_num_threads())
            .map(|_| ready.recv_timeout(timeout).unwrap())
            .collect();
        let (stolen, running) = mpsc::channel();
        let (completed, result) = mpsc::channel();
        let (release, wait) = mpsc::channel::<()>();
        let other = compute.clone();
        compute.spawn(move || {
            let next = simulation.clone();
            simulation
                .install(move || {
                    other.spawn(move || {
                        next.spawn(move || completed.send(()).unwrap());
                        stolen.send(()).unwrap();
                        let _ = wait.recv_timeout(Duration::from_secs(10));
                    });
                    running.recv_timeout(timeout).unwrap();
                })
                .unwrap();
        });
        result.recv_timeout(timeout).unwrap();
        drop(release);
    }

    #[tokio::test]
    async fn generation_cannot_block_on_simulation() {
        let pools = CpuExecutor::build(3).unwrap();
        let simulation = CpuExecutor {
            pools: pools.clone(),
            class: CpuWorkClass::Simulation,
        };
        let generation = CpuExecutor {
            pools,
            class: CpuWorkClass::Generation,
        };
        let result = generation.run(move || simulation.install(|| ())).await;
        assert!(matches!(result, Err(SchedulerError::Backend(_))));
    }

    #[test]
    fn generation_progresses_when_compute_jobs_wait_on_simulation() {
        let pools = CpuExecutor::build(4).unwrap();
        let executor = |class| CpuExecutor {
            pools: pools.clone(),
            class,
        };
        let compute = executor(CpuWorkClass::Compute);
        let generation = executor(CpuWorkClass::Generation);
        let (request, requests) = mpsc::channel();
        let (done, results) = mpsc::channel();
        for _ in 0..2 {
            let simulation = executor(CpuWorkClass::Simulation);
            let request = request.clone();
            let done = done.clone();
            compute.spawn(move || {
                let result = simulation.install(|| {
                    let (generated, chunk) = mpsc::channel();
                    request.send(generated).unwrap();
                    chunk.recv_timeout(Duration::from_secs(10))
                });
                let _ = done.send(result.unwrap());
            });
        }

        // Both compute jobs must still occupy the background reserve when generation starts.
        let timeout = Duration::from_secs(5);
        let first = requests.recv_timeout(timeout).unwrap();
        let second = requests.recv_timeout(timeout).unwrap();
        for generated in [first, second] {
            generation.spawn(move || generated.send(()).unwrap());
        }
        for _ in 0..2 {
            results.recv_timeout(timeout).unwrap().unwrap();
        }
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
        assert_eq!(value.unwrap(), 42);
    }
}
