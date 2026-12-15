//! Queues changes that affect a whole world.
//!
//! Replacing a generator is one such change. A worker can compile the new
//! generator while the world continues to tick. The caller then queues the
//! update and checks that it still applies before publishing it. Chunks that
//! have already started generation can keep their original generator.
//!
//! Ordinary gameplay goes directly to the regions involved. Two distant
//! groups of chunks can tick without waiting for a turn in the world queue.

use crate::{
    ExecutionDomain, GlobalScheduler, SchedulerConfig, SchedulerError, SchedulerService,
    SchedulerSnapshot, SchedulerState, TaskExecutor, TaskHandle, TaskRequest, WorldDomainId,
};

/// A bounded task queue for one world.
///
/// Create one scheduler per world and use [`domain`](Self::domain) when building
/// a [`TaskRequest`]. Each scheduler polls one task at a time. If a task suspends,
/// another can change world settings before it resumes.
///
/// The queue does not reserve gameplay regions. Use the relevant
/// [`RegionOwner`](crate::RegionOwner) when a task needs live region state.
#[derive(Clone)]
pub struct WorldScheduler {
    inner: GlobalScheduler,
    id: WorldDomainId,
}

impl WorldScheduler {
    pub fn start(
        id: WorldDomainId,
        config: SchedulerConfig,
        executor: &dyn TaskExecutor,
    ) -> Result<Self, SchedulerError> {
        Ok(Self {
            inner: GlobalScheduler::start_domain(ExecutionDomain::World(id), config, executor)?,
            id,
        })
    }

    #[must_use]
    pub const fn domain(&self) -> ExecutionDomain {
        ExecutionDomain::World(self.id)
    }

    pub fn submit<T: Send + 'static>(
        &self,
        request: TaskRequest<T>,
    ) -> Result<TaskHandle<T>, SchedulerError> {
        self.inner.submit(request)
    }

    /// Stops accepting tasks and drops them between polls. An active poll may finish.
    pub fn stop(&self) {
        self.inner.stop();
    }
}

impl SchedulerService for WorldScheduler {
    fn config(&self) -> SchedulerConfig {
        self.inner.config()
    }

    fn state(&self) -> SchedulerState {
        self.inner.state()
    }

    fn snapshot(&self) -> SchedulerSnapshot {
        self.inner.snapshot()
    }

    fn submit(&self, request: TaskRequest) -> Result<TaskHandle, SchedulerError> {
        self.submit(request)
    }
}
