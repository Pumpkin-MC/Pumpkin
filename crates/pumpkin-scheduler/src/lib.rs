//! Schedules asynchronous tasks, coordinates access to regions and runs CPU work for the server.
//!
//! A world can tick two distant groups of chunks at the same time. If a player in one group
//! interacts with an entity in the other, the operation needs access to both. The world
//! decides which regions are involved. The scheduler keeps them reserved for the operation
//! and its callbacks, even when the work resumes on another thread.
//!
//! # Choosing where to run work
//!
//! Use a [`GlobalScheduler`] for server-wide tasks and a [`WorldScheduler`] for changes
//! shared by one world. Each queue polls one task at a time. When a task suspends, another
//! can run before it resumes. For example, a generator update prepared in the background
//! must still check that the world is loaded and the configuration has not changed.
//!
//! For gameplay, use the region's [`RegionOwner`] directly. An operation confined to one
//! region can start with [`RegionOwner::try_run`]. If the region is busy, the worker can
//! move on to another region while the caller waits asynchronously. Operations that need
//! several regions can reserve them together with [`RegionOwner::run_group`].
//!
//! # CPU workers
//!
//! A [`TaskExecutor`] drives the task queues. Keep each poll short so other tasks get a
//! turn. Send CPU-intensive work such as chunk generation to a [`CpuExecutor`]. When a
//! job needs live region state, [`RegionOwner::run_on`] keeps the region reserved until
//! the worker finishes, even if the caller stops waiting for the result.

mod backend;
mod cpu;
mod domain;
mod error;
mod global;
mod region;
mod scheduler;
mod task;
mod wait;
mod world;

pub use backend::{ExecutorFuture, TaskExecutor};
pub use cpu::{CpuExecutor, CpuWorkClass};
pub use domain::{
    EntityDomainId, ExecutionDomain, ExternalDomainId, RegionDomainId, WorldDomainId,
};
pub use error::SchedulerError;
pub use global::GlobalScheduler;
pub use region::{
    RegionContext, RegionInvocation, RegionInvocationGuard, RegionOwner, RegionOwnerToken,
    RegionRoute, RegionScheduler, RegionSession,
};
pub use scheduler::{SchedulerConfig, SchedulerService, SchedulerSnapshot, SchedulerState};
pub use task::{
    SchedulerTaskId, TaskCompletion, TaskContext, TaskFuture, TaskHandle, TaskRequest, TaskWork,
};

pub use wait::WaitScope;
pub use world::WorldScheduler;
