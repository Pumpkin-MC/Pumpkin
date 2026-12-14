use crate::{
    ExecutionDomain, GlobalScheduler, SchedulerConfig, SchedulerError, SchedulerService,
    SchedulerSnapshot, SchedulerState, TaskExecutor, TaskHandle, TaskRequest, WorldDomainId,
};

/// A bounded task queue for shared world settings and generator updates.
///
/// Each world polls its own queue. Only one task is polled at a time, but a task
///
/// awaiting a result lets other tasks run. CPU-heavy work runs on a separate pool.
/// Gameplay operations use region locks and do not go through this queue.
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
