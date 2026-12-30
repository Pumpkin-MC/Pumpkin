//! Configuration and queue statistics shared by the domain schedulers.
//!
//! The capacity limit bounds the number of outstanding tasks. The poll budget
//! limits how many times the driver polls tasks before yielding to the runtime.
//! Neither limit interrupts a task in the middle of a poll.

use std::{num::NonZeroUsize, time::Duration};

use crate::{SchedulerError, TaskHandle, TaskRequest};

/// Sets the capacity and polling limits for a task queue.
///
/// A pending task still counts towards `maximum_tasks`. After `turns_per_poll`
/// task polls, the driver yields to the runtime. A poll that takes at least
/// `slow_turn_threshold` is logged and counted in [`SchedulerSnapshot::slow_turns`].
#[derive(Clone, Copy, Debug)]
pub struct SchedulerConfig {
    maximum_tasks: NonZeroUsize,
    turns_per_poll: NonZeroUsize,
    slow_turn_threshold: Duration,
}

impl SchedulerConfig {
    #[must_use]
    pub const fn new(
        maximum_tasks: NonZeroUsize,
        turns_per_poll: NonZeroUsize,
        slow_turn_threshold: Duration,
    ) -> Self {
        Self {
            maximum_tasks,
            turns_per_poll,
            slow_turn_threshold,
        }
    }
    #[must_use]
    pub const fn maximum_tasks(self) -> NonZeroUsize {
        self.maximum_tasks
    }
    #[must_use]
    pub const fn turns_per_poll(self) -> NonZeroUsize {
        self.turns_per_poll
    }
    #[must_use]
    pub const fn slow_turn_threshold(self) -> Duration {
        self.slow_turn_threshold
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SchedulerState {
    Accepting,
    Stopped,
}

/// The number of ready, running and pending tasks in one queue.
///
/// A task counts as running until its poll returns, even if it wakes itself
/// or the scheduler stops. The slow poll count accumulates over the lifetime
/// of the queue.
#[derive(Clone, Copy, Debug)]
pub struct SchedulerSnapshot {
    pub(crate) ready: usize,
    pub(crate) running: usize,
    pub(crate) pending: usize,
    pub(crate) slow_turns: u64,
}

impl SchedulerSnapshot {
    #[must_use]
    pub const fn ready(self) -> usize {
        self.ready
    }
    #[must_use]
    pub const fn running(self) -> usize {
        self.running
    }
    #[must_use]
    pub const fn pending(self) -> usize {
        self.pending
    }
    #[must_use]
    pub const fn slow_turns(self) -> u64 {
        self.slow_turns
    }
}

/// Common interface for inspecting queues and submitting tasks that return `()`.
///
/// Use the concrete scheduler's `submit` method when the caller needs a typed result.
pub trait SchedulerService: Send + Sync + 'static {
    fn config(&self) -> SchedulerConfig;
    fn state(&self) -> SchedulerState;
    fn snapshot(&self) -> SchedulerSnapshot;
    fn submit(&self, request: TaskRequest) -> Result<TaskHandle, SchedulerError>;
}
