//! This module coordinates changes to a level's generator while chunks are
//! still being generated.
//!
//! Generating a chunk takes several stages. A plugin can replace the generator
//! after a chunk has its biomes but before the same chunk gets its terrain.
//! To keep those stages consistent, the chunk scheduler holds on to the
//! [`GeneratorSnapshot`] it used to create or load the proto chunk. Subsequent
//! stages keep that snapshot except when retrying failed noise or when a
//! worldgen worker or overlay changes. The plugin API applies those changes
//! to every phase that has yet to start, preserving the earlier output.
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
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use arc_swap::ArcSwap;
use pumpkin_scheduler::{
    ExecutorFuture, SchedulerConfig, SchedulerError, TaskExecutor, TaskRequest, WorldDomainId,
    WorldScheduler,
};
use tokio::{runtime::Handle, sync::Semaphore};

use crate::chunk_system::StagedChunkEnum;
use crate::generation::generator::WorldGenerator;

const MAXIMUM_COORDINATION_TASKS: usize = 128;
const TURNS_PER_POLL: usize = 32;
static NEXT_WORLD_DOMAIN: AtomicU64 = AtomicU64::new(1);

/// A world generator and the revision at which the level installed it.
///
/// Read both from [`Level::world_gen_snapshot`](crate::level::Level::world_gen_snapshot)
/// when preparing a change to an existing generator. Pass the revision to
/// [`Level::update_world_gen`](crate::level::Level::update_world_gen)
/// so a concurrent replacement invalidates the change.
pub struct GeneratorSnapshot {
    pub revision: u64,
    pub generator: Arc<WorldGenerator>,
    last_worker_update: WorkerUpdate,
}

#[derive(Clone)]
enum WorkerUpdate {
    None,
    Current,
    Previous(Arc<GeneratorSnapshot>),
}

impl GeneratorSnapshot {
    fn publish(
        self: &Arc<Self>,
        current: &ArcSwap<Self>,
        generator: Arc<WorldGenerator>,
    ) -> Result<(), String> {
        if Arc::ptr_eq(&generator, &self.generator) {
            return Ok(());
        }
        let revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| "world generator revisions exhausted".to_string())?;
        // Both installing and withdrawing a worker affect the next unstarted phase.
        let last_worker_update = if matches!(generator.as_ref(), WorldGenerator::Hybrid(_))
            || matches!(self.generator.as_ref(), WorldGenerator::Hybrid(_))
        {
            WorkerUpdate::Current
        } else if matches!(self.last_worker_update, WorkerUpdate::Current) {
            WorkerUpdate::Previous(self.clone())
        } else {
            self.last_worker_update.clone()
        };
        current.store(Arc::new(Self {
            revision,
            generator,
            last_worker_update,
        }));
        Ok(())
    }

    fn for_stage(self: &Arc<Self>, pinned: Arc<Self>) -> Arc<Self> {
        let update = match &self.last_worker_update {
            WorkerUpdate::None => return pinned,
            WorkerUpdate::Current => self,
            WorkerUpdate::Previous(snapshot) => snapshot,
        };
        if update.revision > pinned.revision {
            update.clone()
        } else {
            pinned
        }
    }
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
    callback_worker: OnceLock<Result<rayon::ThreadPool, String>>,
    callback_active: Arc<AtomicBool>,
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
                last_worker_update: WorkerUpdate::None,
                generator,
            })),
            active: Arc::new(Mutex::new(true)),
            update_slots: Arc::new(Semaphore::new(MAXIMUM_COORDINATION_TASKS)),
            scheduler: Mutex::new(None),
            callback_worker: OnceLock::new(),
            callback_active: Arc::default(),
            id: WorldDomainId::new(NEXT_WORLD_DOMAIN.fetch_add(1, Ordering::Relaxed)),
        }
    }

    pub fn snapshot(&self) -> Arc<GeneratorSnapshot> {
        self.generator_snapshot.load_full()
    }

    /// Legacy guest callbacks can wait on another world's generation. Keep the
    /// shared generation workers available while the guest runs. Guest roots
    /// are serialized, so each level that needs callbacks has just one worker.
    pub fn run_stage(
        &self,
        pinned: Arc<GeneratorSnapshot>,
        phase: StagedChunkEnum,
        run: impl FnOnce(Result<Arc<GeneratorSnapshot>, String>) + Send + 'static,
    ) {
        let stage = self.generator_snapshot.load().for_stage(pinned);
        if !stage.generator.requires_guest_callback(phase) {
            run(Ok(stage));
            return;
        }
        let worker = self.callback_worker.get_or_init(|| {
            rayon::ThreadPoolBuilder::new()
                .num_threads(1)
                .thread_name(|_| "WorldgenCallback".to_string())
                .build()
                .map_err(|err| format!("Failed to start worldgen callback worker: {err}"))
        });
        match worker {
            Ok(worker) => {
                let snapshots = self.generator_snapshot.clone();
                let active = self.callback_active.clone();
                worker.spawn_fifo(move || {
                    let stage = snapshots.load().for_stage(stage);
                    // A worker might have replaced the callback while it was queued.
                    let callback = stage.generator.requires_guest_callback(phase);
                    if callback {
                        active.store(true, Ordering::Release);
                    }
                    run(Ok(stage));
                    if callback {
                        active.store(false, Ordering::Release);
                    }
                });
            }
            Err(err) => run(Err(err.clone())),
        }
    }

    /// A plugin awaiting a chunk holds the admission a legacy generator needs.
    pub fn callback_active(&self) -> bool {
        self.callback_active.load(Ordering::Acquire)
    }

    /// Unload seals the plugin before its final sweep. Take the publication
    /// lock even after shutdown, without reopening the queue for new installs.
    pub fn remove_overlays(&self, owner: &str) -> Result<(), String> {
        let _guard = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous = self.snapshot();
        if let WorldGenerator::Hybrid(hybrid) = previous.generator.as_ref()
            && let Some(next) = hybrid.without_overlays(|o| o.owner.as_deref() == Some(owner))
        {
            previous.publish(
                &self.generator_snapshot,
                Arc::new(WorldGenerator::Hybrid(Box::new(next))),
            )?;
        }
        Ok(())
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
                                previous.publish(&current, generator)?;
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
    use crate::generation::generator::{CustomChunkGenerator, HybridChunkGenerator, OverlayPhases};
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
    async fn generator_changes_preserve_snapshots_and_reject_stale_updates() {
        let coordination = WorldCoordinator::new(generator(1));
        let previous = coordination.snapshot();
        let replacement = generator(2);
        coordination
            .update(&Handle::current(), None, move |_| Ok((replacement, ())))
            .await
            .unwrap();
        assert_eq!(previous.generator.seed(), 1);
        assert_eq!(coordination.snapshot().generator.seed(), 2);
        assert_eq!(coordination.snapshot().revision, previous.revision + 1);
        let result = coordination
            .update(&Handle::current(), Some(previous.revision), |_| {
                Ok((generator(3), ()))
            })
            .await;
        assert!(result.is_err());
        assert_eq!(coordination.snapshot().generator.seed(), 2);
        assert_eq!(coordination.snapshot().revision, previous.revision + 1);
    }

    #[tokio::test]
    async fn removing_overlays_retires_them_for_pinned_chunks_even_after_shutdown() {
        let hybrid = HybridChunkGenerator::from_world_generator(&generator(1)).unwrap();
        let (hybrid, id) = hybrid.with_overlay(
            0,
            Some("first".into()),
            Arc::new(Generator(2)),
            OverlayPhases::default(),
        );
        let (hybrid, _) = hybrid.with_overlay(
            1,
            Some("second".into()),
            Arc::new(Generator(3)),
            OverlayPhases::default(),
        );
        let coordination =
            WorldCoordinator::new(Arc::new(WorldGenerator::Hybrid(Box::new(hybrid))));
        let pinned = coordination.snapshot();
        coordination
            .update(&Handle::current(), None, move |current| {
                let WorldGenerator::Hybrid(hybrid) = current.as_ref() else {
                    unreachable!()
                };
                let next = hybrid.without_overlays(|overlay| overlay.id == id).unwrap();
                Ok((Arc::new(WorldGenerator::Hybrid(Box::new(next))), ()))
            })
            .await
            .unwrap();

        let current = coordination.snapshot().for_stage(pinned.clone());
        let WorldGenerator::Hybrid(hybrid) = current.generator.as_ref() else {
            unreachable!()
        };
        assert_eq!(hybrid.overlays.len(), 1);
        assert_eq!(hybrid.overlays[0].owner.as_deref(), Some("second"));

        coordination.stop();
        coordination.remove_overlays("second").unwrap();
        let cleaned = coordination.snapshot().for_stage(pinned);
        let WorldGenerator::Hybrid(hybrid) = cleaned.generator.as_ref() else {
            unreachable!()
        };
        assert!(hybrid.overlays.is_empty());
        assert_eq!(cleaned.revision, current.revision + 1);
        coordination.remove_overlays("second").unwrap();
        assert_eq!(coordination.snapshot().revision, cleaned.revision);
        assert!(
            coordination
                .update(&Handle::current(), None, |_| Ok((generator(4), ())))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn queued_callbacks_do_not_hold_shared_generation_capacity() {
        struct Callback;
        impl CustomChunkGenerator for Callback {
            fn dimension(&self) -> &Dimension {
                &Dimension::OVERWORLD
            }
            fn seed(&self) -> u64 {
                1
            }
            fn requires_guest_callback(&self, _stage: StagedChunkEnum) -> bool {
                true
            }
        }
        let source = WorldCoordinator::new(Arc::new(WorldGenerator::Custom(Arc::new(Callback))));
        let target = WorldCoordinator::new(generator(2));
        let (ready, entered) = tokio::sync::oneshot::channel();
        let (finish, wait) = std::sync::mpsc::channel();
        let (done, finished) = tokio::sync::oneshot::channel();
        // A single shared worker must be able to dispatch B while A waits.
        let shared = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap();
        shared.spawn_fifo(move || {
            source.run_stage(source.snapshot(), StagedChunkEnum::Noise, move |stage| {
                let _ = ready.send(stage.map(|snapshot| snapshot.generator.seed()));
                let _ = wait.recv_timeout(Duration::from_secs(10));
            });
        });
        assert_eq!(entered.await.unwrap().unwrap(), 1);
        shared.spawn_fifo(move || {
            target.run_stage(target.snapshot(), StagedChunkEnum::Noise, move |stage| {
                let _ = done.send(stage.map(|snapshot| snapshot.generator.seed()));
            });
        });
        let result = tokio::time::timeout(Duration::from_secs(5), finished).await;
        let _ = finish.send(());
        assert_eq!(result.unwrap().unwrap().unwrap(), 2);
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
}
