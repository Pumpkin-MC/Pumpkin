//! Connects a scheduler's task queue to the application's async runtime.
//!
//! Each queue has one driver future. The runtime polls this future when a task
//! arrives or wakes up. The driver chooses which ready tasks to poll in turn.

use std::{future::Future, pin::Pin};

use crate::SchedulerError;

pub type ExecutorFuture = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// Schedules a queue's driver on the application's async runtime.
///
/// An executor that accepts the driver must poll it and honor its wakeups.
/// Running it to completion inside [`spawn`](Self::spawn) would prevent the
/// caller from receiving the scheduler it just started. Dropping the driver
/// closes the queue and fails outstanding handles with [`SchedulerError::Stopped`].
pub trait TaskExecutor: Send + Sync + 'static {
    fn spawn(&self, future: ExecutorFuture) -> Result<(), SchedulerError>;
}
