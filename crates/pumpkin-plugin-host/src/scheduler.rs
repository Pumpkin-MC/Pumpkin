use crate::{HostContext, HostResult};
use pumpkin_macros::api;
use std::sync::{Arc, Weak, atomic::Ordering};

pub const API_SINCE: &str = "0.1.0";

/// Plugin instance that owns scheduled tasks.
pub trait TaskOwner: Send + Sync {
    fn schedule_delayed_task(
        self: Arc<Self>,
        handler_id: u32,
        delay_ticks: u64,
        current_tick: u64,
    ) -> u32;

    fn schedule_repeating_task(
        self: Arc<Self>,
        handler_id: u32,
        delay_ticks: u64,
        period_ticks: u64,
        current_tick: u64,
    ) -> u32;

    fn cancel_task(&self, task_id: u32);
}

fn require_task_owner(ctx: &HostContext<'_>) -> HostResult<Arc<dyn TaskOwner>> {
    ctx.task_owner
        .as_ref()
        .and_then(Weak::upgrade)
        .ok_or("Plugin not found")
}

/// Schedules a task to be executed once after the specified number of ticks.
///
/// * `handler-id`: The unique ID of the handler to call when the task executes.
/// * `delay-ticks`: The number of game ticks to wait before execution (20 ticks = 1 second).
///
/// Returns a unique task ID that can be used to cancel the task.
#[api]
pub fn schedule_delayed_task(
    ctx: &HostContext<'_>,
    handler_id: u32,
    delay_ticks: u64,
) -> HostResult<u32> {
    let plugin = require_task_owner(ctx)?;
    let server = ctx.require_server()?;
    let tick_count = server.tick_count.load(Ordering::Relaxed) as u64;
    Ok(plugin.schedule_delayed_task(handler_id, delay_ticks, tick_count))
}

/// Schedules a task to be executed repeatedly.
///
/// * `handler-id`: The unique ID of the handler to call when the task executes.
/// * `delay-ticks`: The number of game ticks to wait before the first execution.
/// * `period-ticks`: The number of game ticks between subsequent executions.
///
/// Returns a unique task ID that can be used to cancel the task.
#[api]
pub fn schedule_repeating_task(
    ctx: &HostContext<'_>,
    handler_id: u32,
    delay_ticks: u64,
    period_ticks: u64,
) -> HostResult<u32> {
    let plugin = require_task_owner(ctx)?;
    let server = ctx.require_server()?;
    let tick_count = server.tick_count.load(Ordering::Relaxed) as u64;
    Ok(plugin.schedule_repeating_task(handler_id, delay_ticks, period_ticks, tick_count))
}

/// Cancels a scheduled task if it hasn't finished yet.
///
/// * `task-id`: The ID of the task to cancel.
#[api]
pub fn cancel_task(ctx: &HostContext<'_>, task_id: u32) -> HostResult<()> {
    let plugin = require_task_owner(ctx)?;
    plugin.cancel_task(task_id);
    Ok(())
}
