//! Use a [`GlobalScheduler`] for server-wide tasks and a [`WorldScheduler`] for changes
//! shared by one world. Each queue polls one task at a time. When a task suspends, another
//! can run before it resumes. For example, a generator update prepared in the background
//! must still check that the world is loaded and the configuration has not changed.
//!
//! A [`TaskExecutor`] drives the task queues. Send CPU-intensive work such as chunk generation to a [`CpuExecutor`].

mod backend;
mod cpu;
mod domain;
mod error;
mod global;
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
pub use scheduler::{SchedulerConfig, SchedulerService, SchedulerSnapshot, SchedulerState};
pub use task::{SchedulerTaskId, TaskContext, TaskFuture, TaskHandle, TaskRequest, TaskWork};

pub use world::WorldScheduler;
