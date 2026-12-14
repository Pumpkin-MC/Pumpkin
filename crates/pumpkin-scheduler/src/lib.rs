//! Queues async tasks and coordinates access to region state.
//!
//! `GlobalScheduler` and `WorldScheduler` poll one task at a time. When a task awaits,
//! another task can run, so the queue alone does not give a task exclusive access to game state.
//! `RegionOwner` keeps a region available to one operation and its callbacks until they
//! finish, including time spent awaiting. The operation can resume on another worker.
//!
//! `CpuExecutor` runs synchronous jobs on separate simulation and background pools.
//! This keeps generation and compilation from filling the simulation pool. Callers
//! must still lock the regions they access and limit the memory held by queued jobs.
//! Entity and External domains are defined, but their routing is not implemented here.

mod backend;
mod cpu;
mod domain;
mod error;
mod global;
mod region;
mod scheduler;
mod task;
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
pub use task::{SchedulerTaskId, TaskContext, TaskFuture, TaskHandle, TaskRequest, TaskWork};

pub use world::WorldScheduler;
