//! Task scheduling
//!
//! Scheduling and cancelling are synchronous host calls, so you can do them anywhere; the task
//! body is an async callback that the host starts when the task fires, and it can await host
//! imports like any other handler
//!
//! # Where to look
//!
//! * [`schedule_delayed_task`] runs a task once
//! * [`schedule_repeating_task`] runs it on a period
//! * [`ScheduledTask::cancel`] stops future runs

use std::{
    collections::BTreeMap,
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
};

use crate::{
    Server, handlers,
    host::scheduler,
    owner::{self, OwnerId},
    registry::LocalBoxFuture,
};

type DelayedHandler = Box<dyn FnOnce(Server) -> LocalBoxFuture<'static, ()> + Send>;
type RepeatingHandler = Box<dyn Fn(Server) -> LocalBoxFuture<'static, ()> + Send + Sync>;

pub(crate) enum TaskHandler {
    Delayed {
        callback: Mutex<Option<DelayedHandler>>,
        key: u32,
    },
    Repeating(RepeatingHandler),
}

impl TaskHandler {
    /// The future of one run. A delayed task runs once, so later calls return `None`.
    pub(crate) fn start(&self, server: Server) -> Option<LocalBoxFuture<'static, ()>> {
        match self {
            Self::Delayed { callback, key } => {
                forget(*key);
                let callback = callback
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                callback.map(|callback| callback(server))
            }
            Self::Repeating(callback) => Some(callback(server)),
        }
    }
}

type Tasks = BTreeMap<u32, (OwnerId, Arc<scheduler::ScheduledTask>)>;

/// Every task that can still run, by key, so a plugin's tasks stop when it unloads.
static TASKS: Mutex<Tasks> = Mutex::new(BTreeMap::new());

static NEXT_KEY: AtomicU32 = AtomicU32::new(0);

fn tasks() -> std::sync::MutexGuard<'static, Tasks> {
    TASKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn forget(key: u32) {
    tasks().remove(&key);
}

/// A scheduled task. Dropping it leaves the task scheduled.
pub struct ScheduledTask {
    key: u32,
    task: Arc<scheduler::ScheduledTask>,
}

impl ScheduledTask {
    fn track(key: u32, task: scheduler::ScheduledTask) -> Self {
        let task = Arc::new(task);
        tasks().insert(key, (owner::current(), Arc::clone(&task)));
        Self { key, task }
    }

    /// Stops future runs. A run that is already suspended keeps going until it finishes or the
    /// host cancels it; calling this again does nothing
    pub fn cancel(&self) {
        self.task.cancel();
        forget(self.key);
    }
}

/// Schedules a task to run once after `delay_ticks`
///
/// The closure is consumed when the task runs, so it may move captured values into its future
///
/// # Examples
///
/// ```rust,ignore
/// scheduler::schedule_delayed_task(20, |server| async move {
///     server
///         .broadcast_message(
///             TextComponent::text("one second later"),
///             TextComponent::text("Server"),
///         )
///         .await;
/// });
/// ```
pub fn schedule_delayed_task<F, Fut>(delay_ticks: u64, handler: F) -> ScheduledTask
where
    F: FnOnce(Server) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + 'static,
{
    let handler: DelayedHandler = Box::new(move |server| Box::pin(handler(server)));
    let key = NEXT_KEY.fetch_add(1, Ordering::Relaxed);
    let id = handlers::send_task(TaskHandler::Delayed {
        callback: Mutex::new(Some(handler)),
        key,
    });
    ScheduledTask::track(key, scheduler::schedule_delayed_task(id, delay_ticks))
}

/// Schedules a task to run after `delay_ticks` and then every `period_ticks`
///
/// A run can start while an earlier one is still suspended, so runs may overlap; the closure must
/// not assume exclusive access to state it shares between runs
///
/// # Examples
///
/// ```rust,ignore
/// let task = scheduler::schedule_repeating_task(20, 20 * 60, |server| async move {
///     server
///         .broadcast_message(
///             TextComponent::text("another minute"),
///             TextComponent::text("Server"),
///         )
///         .await;
/// });
/// ```
pub fn schedule_repeating_task<F, Fut>(
    delay_ticks: u64,
    period_ticks: u64,
    handler: F,
) -> ScheduledTask
where
    F: Fn(Server) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + 'static,
{
    let handler: RepeatingHandler = Box::new(move |server| Box::pin(handler(server)));
    let key = NEXT_KEY.fetch_add(1, Ordering::Relaxed);
    let id = handlers::send_task(TaskHandler::Repeating(handler));
    ScheduledTask::track(
        key,
        scheduler::schedule_repeating_task(id, delay_ticks, period_ticks),
    )
}

/// Cancels the tasks `owner` scheduled, so the host stops running them once it unloads.
pub(crate) fn cancel_owned(owner: OwnerId) {
    let owned: Vec<_> = {
        let mut tasks = tasks();
        let keys: Vec<u32> = tasks
            .iter()
            .filter(|(_, (entry, _))| *entry == owner)
            .map(|(key, _)| *key)
            .collect();
        keys.iter().filter_map(|key| tasks.remove(key)).collect()
    };
    for (_, task) in owned {
        task.cancel();
    }
}
