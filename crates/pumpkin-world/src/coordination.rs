//! This module coordinates changes to a level's generator while chunks are
//! still being generated.
//!
//! Generating a chunk takes several stages. A plugin can replace the generator
//! after a chunk has its biomes but before the same chunk gets its terrain.
//! To keep those stages consistent, the chunk scheduler holds on to the
//! [`GeneratorSnapshot`] it used to create or load the proto chunk. Subsequent
//! stages for that chunk use the same snapshot. New loads can pick up the
//! replacement as soon as the world scheduler publishes it.
//!
//! # Updating a generator
//!
//! Compiling a generator can take much longer than installing it. The level
//! limits the number of updates in progress, and a separate limit bounds
//! compilations across all worlds. Background workers do the compilation so
//! the world scheduler only has to apply the result.
//!
//! An update built from a particular snapshot can supply its revision. The
//! scheduler checks that revision just before applying the update. If a
//! second plugin has changed the generator in the meantime, the first plugin
//! gets an error instead of overwriting the newer configuration. Unloading
//! the world also prevents queued updates from taking effect.

use std::{
    num::NonZeroUsize,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use arc_swap::ArcSwap;
use pumpkin_scheduler::{
    CpuExecutor, CpuWorkClass, ExecutorFuture, SchedulerConfig, SchedulerError, TaskExecutor,
    TaskRequest, WorldDomainId, WorldScheduler,
};
use tokio::{
    runtime::Handle,
    sync::{OwnedSemaphorePermit, Semaphore},
};
use tokio_util::sync::CancellationToken;

use crate::generation::generator::WorldGenerator;

const MAXIMUM_COORDINATION_TASKS: usize = 128;
const TURNS_PER_POLL: usize = 32;
static COMPILATION_SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();
static NEXT_WORLD_DOMAIN: AtomicU64 = AtomicU64::new(1);

/// A world generator and the revision at which the level installed it.
///
/// Read both from [`Level::world_gen_snapshot`](crate::level::Level::world_gen_snapshot)
/// when preparing a change to an existing generator. Pass the revision to
/// [`Level::prepare_world_gen_update`](crate::level::Level::prepare_world_gen_update)
/// so a concurrent replacement invalidates the change.
pub struct GeneratorSnapshot {
    pub revision: u64,
    pub generator: Arc<WorldGenerator>,
}

/// Serializes generator updates and short changes to shared settings for one level.
///
/// [`Self::coordinate`] takes the same lock as generator replacement and
/// unloading. Use it for a synchronous change such as setting the world time.
/// Code that also changes blocks or entities must acquire the relevant
/// gameplay regions separately.
pub(crate) struct WorldCoordinator {
    generator_snapshot: Arc<ArcSwap<GeneratorSnapshot>>,
    // Holding this lock prevents unloading while a world setting or generator update is applied.
    active: Arc<Mutex<bool>>,
    update_slots: Arc<Semaphore>,
    scheduler: Mutex<Option<WorldScheduler>>,
    id: WorldDomainId,
    stopped: CancellationToken,
}

struct TokioExecutor(Handle);

impl TaskExecutor for TokioExecutor {
    fn spawn(&self, future: ExecutorFuture) -> Result<(), SchedulerError> {
        self.0.spawn(future);
        Ok(())
    }
}

impl WorldCoordinator {
    pub fn new(generator: Arc<WorldGenerator>) -> Self {
        Self {
            generator_snapshot: Arc::new(ArcSwap::from_pointee(GeneratorSnapshot {
                revision: 0,
                generator,
            })),
            active: Arc::new(Mutex::new(true)),
            update_slots: Arc::new(Semaphore::new(MAXIMUM_COORDINATION_TASKS)),
            scheduler: Mutex::new(None),
            stopped: CancellationToken::new(),
            id: WorldDomainId::new(NEXT_WORLD_DOMAIN.fetch_add(1, Ordering::Relaxed)),
        }
    }

    pub fn snapshot(&self) -> Arc<GeneratorSnapshot> {
        self.generator_snapshot.load_full()
    }

    /// Changes shared world settings while blocking unloading and generator updates.
    /// The closure must not await or call plugins while holding the lock.
    pub fn coordinate<T>(&self, operation: impl FnOnce() -> T) -> Result<T, String> {
        let active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !*active {
            return Err("the world is unloading".to_string());
        }
        Ok(operation())
    }

    /// Applies a short change to the generator currently installed in the level.
    ///
    /// Pass `None` when the change can apply to any current configuration.
    /// Returning the same generator leaves its revision unchanged.
    // ASYNC: Waits for space in the update queue, then for the configuration change to finish.
    pub async fn update<T: Send + 'static>(
        &self,
        runtime: &Handle,
        expected_revision: Option<u64>,
        update: impl FnOnce(&Arc<WorldGenerator>) -> Result<(Arc<WorldGenerator>, T), String>
        + Send
        + 'static,
    ) -> Result<T, String> {
        let permit = self
            .update_slots
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| "the world is unloading".to_string())?;
        self.commit(runtime, expected_revision, permit, update)
            .await
    }

    /// Prepares a generator on a background worker and queues the result for installation.
    ///
    /// Only `update` runs under the world lock. A caller can stop waiting while
    /// `prepare` is still running, so the worker keeps its compilation slot
    /// until the job finishes.
    // ASYNC: Waits for a compilation slot, its result, and the configuration update.
    pub async fn prepare_update<P: Send + 'static, T: Send + 'static>(
        &self,
        runtime: &Handle,
        expected_revision: Option<u64>,
        prepare: impl FnOnce() -> Result<P, String> + Send + 'static,
        update: impl FnOnce(&Arc<WorldGenerator>, P) -> Result<(Arc<WorldGenerator>, T), String>
        + Send
        + 'static,
    ) -> Result<T, String> {
        let permit = self
            .update_slots
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| "the world is unloading".to_string())?;
        let capacity = COMPILATION_SLOTS.get_or_init(|| {
            let cpus = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
            Arc::new(Semaphore::new(cpus.div_ceil(2).clamp(1, 4)))
        });
        let cpu_permit = tokio::select! {
            biased;
            () = self.stopped.cancelled() => return Err("the world is unloading".to_string()),
            permit = capacity.clone().acquire_owned() =>
                permit.map_err(|_| "worldgen preparation is unavailable".to_string())?,
        };
        let executor =
            CpuExecutor::shared(CpuWorkClass::Compilation).map_err(|err| err.to_string())?;
        let active = self.active.clone();
        let (send, receive) = tokio::sync::oneshot::channel();
        executor.spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if !*active
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                {
                    return Err("the world is unloading".to_string());
                }
                // A cancelled caller cannot release capacity while compilation still runs.
                let prepared = prepare();
                drop(cpu_permit);
                prepared.map(|value| (value, permit))
            }))
            .unwrap_or_else(|_| Err("worldgen preparation panicked".to_string()));
            let _ = send.send(result);
        });
        let (prepared, permit) = receive
            .await
            .map_err(|_| "worldgen preparation stopped".to_string())??;
        self.commit(runtime, expected_revision, permit, move |current| {
            update(current, prepared)
        })
        .await
    }

    async fn commit<T: Send + 'static>(
        &self,
        runtime: &Handle,
        expected_revision: Option<u64>,
        permit: OwnedSemaphorePermit,
        update: impl FnOnce(&Arc<WorldGenerator>) -> Result<(Arc<WorldGenerator>, T), String>
        + Send
        + 'static,
    ) -> Result<T, String> {
        let scheduler = {
            let mut slot = self
                .scheduler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !*self
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
            {
                return Err("the world is unloading".to_string());
            }
            if slot.is_none() {
                let config = SchedulerConfig::new(
                    NonZeroUsize::new(MAXIMUM_COORDINATION_TASKS).unwrap_or(NonZeroUsize::MIN),
                    NonZeroUsize::new(TURNS_PER_POLL).unwrap_or(NonZeroUsize::MIN),
                    Duration::from_millis(10),
                );
                *slot = Some(
                    WorldScheduler::start(self.id, config, &TokioExecutor(runtime.clone()))
                        .map_err(|err| err.to_string())?,
                );
            }
            slot.as_ref()
                .cloned()
                .ok_or_else(|| "world scheduler did not start".to_string())?
        };
        let current = self.generator_snapshot.clone();
        let active = self.active.clone();
        let task = scheduler
            .submit(TaskRequest::new(scheduler.domain(), move |_| async move {
                let result = {
                    let active = active
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if *active {
                        let previous = current.load_full();
                        if expected_revision.is_some_and(|revision| revision != previous.revision) {
                            Err(
                                "the generator configuration changed before this update could commit".to_string(),
                            )
                        } else {
                            update(&previous.generator).and_then(|(generator, value)| {
                                if !Arc::ptr_eq(&generator, &previous.generator) {
                                    let revision =
                                        previous.revision.checked_add(1).ok_or_else(|| {
                                            "world generator revisions exhausted".to_string()
                                        })?;
                                    current.store(Arc::new(GeneratorSnapshot {
                                        revision,
                                        generator,
                                    }));
                                }
                                Ok(value)
                            })
                        }
                    } else {
                        Err("the world is unloading".to_string())
                    }
                };
                // Count this update against the queue limit until the task is removed,
                // even if its caller has stopped waiting for the result.
                Ok((result, permit))
            }))
            .map_err(|err| err.to_string())?;
        let (result, _permit) = task.await.map_err(|err| err.to_string())?;
        result
    }

    pub fn stop(&self) {
        *self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = false;
        self.update_slots.close();
        self.stopped.cancel();
        if let Some(scheduler) = self
            .scheduler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            scheduler.stop();
        }
    }
}

impl Drop for WorldCoordinator {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generation::generator::CustomChunkGenerator;
    use pumpkin_data::dimension::Dimension;
    use std::{
        future::Future,
        task::{Context, Poll},
    };

    struct Generator(u64);

    impl CustomChunkGenerator for Generator {
        fn dimension(&self) -> &Dimension {
            &Dimension::OVERWORLD
        }
        fn seed(&self) -> u64 {
            self.0
        }
    }

    fn generator(seed: u64) -> Arc<WorldGenerator> {
        Arc::new(WorldGenerator::Custom(Arc::new(Generator(seed))))
    }

    #[tokio::test]
    async fn committed_changes_preserve_admitted_snapshots_and_reject_stale_preparation() {
        let coordination = WorldCoordinator::new(generator(1));
        let admitted = coordination.snapshot();
        let replacement = generator(2);
        coordination
            .update(&Handle::current(), None, move |_| Ok((replacement, ())))
            .await
            .unwrap();
        assert_eq!(admitted.generator.seed(), 1);
        assert_eq!(coordination.snapshot().generator.seed(), 2);
        assert_eq!(coordination.snapshot().revision, admitted.revision + 1);
        let result = coordination
            .update(&Handle::current(), Some(admitted.revision), |_| {
                Ok((generator(3), ()))
            })
            .await;
        assert!(result.is_err());
        assert_eq!(coordination.snapshot().generator.seed(), 2);
        assert_eq!(coordination.snapshot().revision, admitted.revision + 1);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn shutdown_rejects_queued_and_waiting_updates_without_publishing() {
        let coordination = WorldCoordinator::new(generator(1));
        let runtime = Handle::current();
        let mut queued = Box::pin(coordination.update(&runtime, None, |_| Ok((generator(2), ()))));
        let mut context = Context::from_waker(futures::task::noop_waker_ref());
        // Queue an update without giving the driver a turn to commit it.
        assert!(matches!(queued.as_mut().poll(&mut context), Poll::Pending));
        let permits = coordination
            .update_slots
            .clone()
            .acquire_many_owned(u32::try_from(MAXIMUM_COORDINATION_TASKS - 1).unwrap())
            .await
            .unwrap();
        let mut waiting = Box::pin(coordination.update(&runtime, None, |_| Ok((generator(3), ()))));
        assert!(matches!(waiting.as_mut().poll(&mut context), Poll::Pending));
        coordination.stop();
        assert!(queued.await.is_err());
        assert!(waiting.await.is_err());
        assert!(
            coordination
                .update(&runtime, None, |_| Ok((generator(4), ())))
                .await
                .is_err()
        );
        assert_eq!(coordination.snapshot().generator.seed(), 1);
        drop(permits);
    }
    #[tokio::test]
    async fn cancelled_preparation_holds_admission_until_the_worker_finishes() {
        let coordination = Arc::new(WorldCoordinator::new(generator(1)));
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let service = coordination.clone();
        let task = tokio::spawn(async move {
            service
                .prepare_update(
                    &Handle::current(),
                    None,
                    move || {
                        let _ = started_tx.send(());
                        release_rx.recv().unwrap();
                        Ok(generator(2))
                    },
                    |_, replacement| Ok((replacement, ())),
                )
                .await
        });
        started_rx.await.unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert_eq!(
            coordination.update_slots.available_permits(),
            MAXIMUM_COORDINATION_TASKS - 1
        );
        release_tx.send(()).unwrap();
        // Acquiring all slots waits for the detached worker to actually finish.
        let _all_slots = coordination
            .update_slots
            .clone()
            .acquire_many_owned(u32::try_from(MAXIMUM_COORDINATION_TASKS).unwrap())
            .await
            .unwrap();
        assert_eq!(coordination.snapshot().generator.seed(), 1);
    }

    #[tokio::test]
    async fn unload_rejects_the_result_of_running_preparation() {
        let coordination = Arc::new(WorldCoordinator::new(generator(1)));
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let service = coordination.clone();
        let task = tokio::spawn(async move {
            service
                .prepare_update(
                    &Handle::current(),
                    None,
                    move || {
                        let _ = started_tx.send(());
                        release_rx.recv().unwrap();
                        Ok(generator(2))
                    },
                    |_, replacement| Ok((replacement, ())),
                )
                .await
        });
        started_rx.await.unwrap();
        coordination.stop();
        release_tx.send(()).unwrap();
        assert!(task.await.unwrap().is_err());
        assert_eq!(coordination.snapshot().generator.seed(), 1);
    }
}
