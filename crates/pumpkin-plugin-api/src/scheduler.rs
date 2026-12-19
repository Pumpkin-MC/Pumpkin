//! Schedules plugin callbacks and gives them access to the parts of the
//! world they need.
//!
//! A plugin might want to remove a temporary block after 100 ticks. Two
//! things have to happen before it can make that change. The delay has to
//! expire, and the plugin needs access to the region containing the block.
//! Other players can change the block in the meantime.
//!
//! # Scheduling a callback
//!
//! Use [`schedule_delayed_task`] to run a callback once or
//! [`schedule_repeating_task`] to run it at regular intervals. Both return
//! a task ID that you can pass to [`cancel_task`]. Delays are measured in
//! server ticks, so the elapsed time depends on how quickly the server ticks.
//!
//! # Working with a region
//!
//! A timer callback starts without a region. In the example above, call
//! [`run_region_task`] from the timer callback and check that the temporary
//! block is still there before removing it. For a change spanning several
//! chunks, use [`run_area_task`]. For a moving target, use [`run_entity_task`]
//! so the host can look up the entity's current region.
//!
//! These calls wait for access and run the callback without adding another
//! tick delay. The regions stay reserved until the callback returns, even
//! while it awaits a future. Finish unrelated work such as a database query
//! before requesting access.

use std::{
    collections::BTreeMap,
    future::Future,
    sync::{Arc, Mutex},
};

use crate::{
    Server,
    host::scheduler,
    registry::{LocalBoxFuture, Registry},
};

type DelayedHandler = Box<dyn FnOnce(Server) -> LocalBoxFuture<'static, ()> + Send>;
type RepeatingHandler = Box<dyn Fn(Server) -> LocalBoxFuture<'static, ()> + Send + Sync>;

enum TaskHandler {
    Delayed(Mutex<Option<DelayedHandler>>),
    Repeating(RepeatingHandler),
}

static TASK_HANDLERS: Registry<TaskHandler> = Registry::new();
/// Connects the task IDs returned by the host to the callbacks stored by the plugin.
///
/// Cancellation starts with a task ID. Dispatch starts with a handler ID.
/// Keeping both mappings lets either path remove a one-shot callback when
/// it is no longer needed.
struct TaskIds {
    by_task: BTreeMap<u32, u32>,
    by_handler: BTreeMap<u32, u32>,
}

impl TaskIds {
    const fn new() -> Self {
        Self {
            by_task: BTreeMap::new(),
            by_handler: BTreeMap::new(),
        }
    }

    fn insert(&mut self, task_id: u32, handler_id: u32) {
        self.by_task.insert(task_id, handler_id);
        self.by_handler.insert(handler_id, task_id);
    }

    fn remove_task(&mut self, task_id: u32) -> Option<u32> {
        let handler_id = self.by_task.remove(&task_id)?;
        self.by_handler.remove(&handler_id);
        Some(handler_id)
    }

    fn remove_handler(&mut self, handler_id: u32) {
        if let Some(task_id) = self.by_handler.remove(&handler_id) {
            self.by_task.remove(&task_id);
        }
    }
}

static TASK_IDS: Mutex<TaskIds> = Mutex::new(TaskIds::new());

pub(crate) async fn dispatch(handler_id: u32, server: Server) {
    let Some(handler) = TASK_HANDLERS.get(handler_id) else {
        return;
    };
    let future = match &*handler {
        TaskHandler::Delayed(callback) => {
            TASK_HANDLERS.take(handler_id);
            TASK_IDS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove_handler(handler_id);
            // Another dispatch may already have cloned the entry. Only one may consume it.
            let callback = callback
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            callback.map(|callback| callback(server))
        }
        TaskHandler::Repeating(callback) => Some(callback(server)),
    };
    if let Some(future) = future {
        future.await;
    }
}

/// Schedules `handler` to run once after `delay_ticks` server ticks.
///
/// The closure can move captured values into its future because it runs
/// at most once. Pass the returned task ID to [`cancel_task`] to cancel a
/// pending run.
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
pub fn schedule_delayed_task<F, Fut>(delay_ticks: u64, handler: F) -> u32
where
    F: FnOnce(Server) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + 'static,
{
    let handler: DelayedHandler = Box::new(move |server| Box::pin(handler(server)));
    let id = TASK_HANDLERS.register(Arc::new(TaskHandler::Delayed(Mutex::new(Some(handler)))));
    let task_id = scheduler::schedule_delayed_task(id, delay_ticks);
    TASK_IDS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(task_id, id);
    task_id
}

/// Schedules `handler` to run after `delay_ticks` and every `period_ticks` thereafter.
///
/// The host schedules the next run when it starts the current one. If the
/// callback awaits a future, the next run may start before that future
/// completes. Account for overlapping calls when sharing mutable state.
///
/// Pass the returned task ID to [`cancel_task`] to stop future runs.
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
pub fn schedule_repeating_task<F, Fut>(delay_ticks: u64, period_ticks: u64, handler: F) -> u32
where
    F: Fn(Server) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + 'static,
{
    let handler: RepeatingHandler = Box::new(move |server| Box::pin(handler(server)));
    let id = TASK_HANDLERS.register(Arc::new(TaskHandler::Repeating(handler)));
    let task_id = scheduler::schedule_repeating_task(id, delay_ticks, period_ticks);
    TASK_IDS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(task_id, id);
    task_id
}

/// Runs `handler` with access to the region containing `pos`.
///
/// Use this for a block in a loaded chunk. The call waits for the callback
/// to finish and does not load the chunk for you.
///
/// # Errors
///
/// Returns an error if the host cannot acquire the region, the region
/// changes while the call waits, or the callback fails.
pub async fn run_region_task<F, Fut>(
    world: &crate::World,
    pos: crate::host::world::BlockPos,
    handler: F,
) -> Result<(), String>
where
    F: FnOnce(Server) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + 'static,
{
    let handler = register_once(handler);
    scheduler::run_region_task(world, pos, handler.0).await
}

/// Runs `handler` with access to the regions covered by `min` and `max`.
///
/// Pass opposite corners of the loaded area, with the lower coordinates
/// in `min`. The host uses the horizontal bounds to find the regions and
/// acquires them together before calling `handler`.
///
/// # Errors
///
/// Returns an error if any region is unavailable, the set of regions
/// changes while waiting, a nested request would deadlock, or the callback
/// fails.
pub async fn run_area_task<F, Fut>(
    world: &crate::World,
    min: crate::host::world::BlockPos,
    max: crate::host::world::BlockPos,
    handler: F,
) -> Result<(), String>
where
    F: FnOnce(Server) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + 'static,
{
    let handler = register_once(handler);
    scheduler::run_area_task(world, min, max, handler.0).await
}

/// Runs `handler` with access to the entity's current region.
///
/// The host checks the entity again after acquiring the region. If it has
/// moved to another region, the callback will not run. A new call looks up
/// the entity at its new location.
///
/// # Errors
///
/// Returns an error if the entity is gone, its region changes before the
/// callback starts, the host cannot acquire the region, or the callback fails.
pub async fn run_entity_task<F, Fut>(entity: &crate::Entity, handler: F) -> Result<(), String>
where
    F: FnOnce(Server) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + 'static,
{
    let handler = register_once(handler);
    scheduler::run_entity_task(entity, handler.0).await
}

/// Keeps a one-shot callback registered while the host waits for a region.
///
/// Hold this guard across the host call. If the request fails or the
/// future is dropped before dispatch, dropping the guard releases the
/// unused callback and its captures.
struct PendingHandler(u32);

impl Drop for PendingHandler {
    fn drop(&mut self) {
        TASK_HANDLERS.take(self.0);
    }
}

fn register_once<F, Fut>(handler: F) -> PendingHandler
where
    F: FnOnce(Server) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + 'static,
{
    let handler: DelayedHandler = Box::new(move |server| Box::pin(handler(server)));
    PendingHandler(
        TASK_HANDLERS.register(Arc::new(TaskHandler::Delayed(Mutex::new(Some(handler))))),
    )
}

/// Cancels future runs of a delayed or repeating task.
///
/// Use the ID returned when scheduling the task. A callback that has
/// already started can continue running after this call returns.
pub fn cancel_task(task_id: u32) {
    scheduler::cancel_task(task_id);
    let handler_id = TASK_IDS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove_task(task_id);
    if let Some(handler_id) = handler_id {
        TASK_HANDLERS.take(handler_id);
    }
}

#[cfg(test)]
mod tests {
    use super::TaskIds;

    #[test]
    fn completed_and_cancelled_tasks_remove_both_ids() {
        let mut ids = TaskIds::new();
        ids.insert(400, 0);
        ids.insert(401, 1);
        ids.insert(402, 2);

        ids.remove_handler(1);
        assert_eq!(ids.remove_task(401), None);
        assert_eq!(ids.remove_task(400), Some(0));
        ids.remove_handler(0);
        assert_eq!(ids.by_handler.get(&2), Some(&402));
        assert_eq!(ids.remove_task(402), Some(2));
        assert!(ids.by_task.is_empty());
        assert!(ids.by_handler.is_empty());
    }
}
