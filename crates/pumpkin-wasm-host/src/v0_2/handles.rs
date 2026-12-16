//! The v0.2 registration functions, which take and return ids where v0.3 returns handles.

use wasmtime::component::{Linker, Resource};

use crate::pumpkin::plugin::{
    context::{Context, HostContext},
    event::{EventPriority, EventType},
    scheduler::Host as SchedulerHost,
};
use crate::state::PluginHostState;

pub fn context_register_event(
    state: &mut PluginHostState,
    context: Resource<Context>,
    handler_id: u32,
    event_type: EventType,
    event_priority: EventPriority,
    blocking: bool,
) -> wasmtime::Result<()> {
    let registration = HostContext::register_event(
        state,
        context,
        handler_id,
        event_type,
        event_priority,
        blocking,
    )?;
    state.drop(registration)
}

pub fn scheduler_schedule_delayed_task(
    state: &mut PluginHostState,
    handler_id: u32,
    delay_ticks: u64,
) -> wasmtime::Result<u32> {
    let task = SchedulerHost::schedule_delayed_task(state, handler_id, delay_ticks)?;
    Ok(state.take(task)?.task_id)
}

pub fn scheduler_schedule_repeating_task(
    state: &mut PluginHostState,
    handler_id: u32,
    delay_ticks: u64,
    period_ticks: u64,
) -> wasmtime::Result<u32> {
    let task =
        SchedulerHost::schedule_repeating_task(state, handler_id, delay_ticks, period_ticks)?;
    Ok(state.take(task)?.task_id)
}

pub fn scheduler_cancel_task(state: &mut PluginHostState, task_id: u32) -> wasmtime::Result<()> {
    state.cancel_task(task_id)
}

/// Registers these in place of the v0.3 functions linked under their names.
pub(super) fn link(linker: &mut Linker<PluginHostState>) -> wasmtime::Result<()> {
    let mut context = linker.instance("pumpkin:plugin/context@0.2.0")?;
    super::wrap!(context, "[method]context.register-event", sync context_register_event,
        (context: Resource<Context>, handler_id: u32, event_type: EventType, event_priority: EventPriority, blocking: bool));
    let mut scheduler = linker.instance("pumpkin:plugin/scheduler@0.2.0")?;
    super::wrap!(scheduler, "schedule-delayed-task", sync scheduler_schedule_delayed_task,
        (handler_id: u32, delay_ticks: u64) -> u32);
    super::wrap!(scheduler, "schedule-repeating-task", sync scheduler_schedule_repeating_task,
        (handler_id: u32, delay_ticks: u64, period_ticks: u64) -> u32);
    super::wrap!(scheduler, "cancel-task", sync scheduler_cancel_task, (task_id: u32));
    Ok(())
}
