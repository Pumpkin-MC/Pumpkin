use crate::{HostContext, HostResult};
use pumpkin_core::server::Server;
use pumpkin_macros::api;
use std::{
    pin::Pin,
    sync::{Arc, Weak, atomic::Ordering},
};

pub const API_SINCE: &str = "0.1.0";

#[api(import = "world")]
pub type World = crate::world::World;
#[api(import = "world")]
pub type Entity = crate::world::Entity;
#[api(import = "common")]
pub type BlockPos = crate::common::BlockPos;

pub enum TaskTarget<'a> {
    Region(&'a World, BlockPos),
    Area(&'a World, BlockPos, BlockPos),
    Entity(&'a Entity),
}

pub type TaskFuture = Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;

/// Plugin instance that owns scheduled tasks.
pub trait TaskOwner: Send + Sync {
    fn run_owned_task(
        self: Arc<Self>,
        server: Arc<Server>,
        target: TaskTarget<'_>,
        handler_id: u32,
    ) -> TaskFuture;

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

async fn run_owned_task(
    ctx: &HostContext<'_>,
    target: TaskTarget<'_>,
    handler_id: u32,
) -> HostResult<Result<(), String>> {
    let plugin = require_task_owner(ctx)?;
    let server = ctx.require_server()?;
    Ok(plugin
        .run_owned_task(server.clone(), target, handler_id)
        .await)
}

/// Runs the callback in the region containing `pos`. Load the chunk before
/// making this call. The region stays reserved until the callback returns.
#[api(since = "0.2.1")]
pub async fn run_region_task(
    ctx: &HostContext<'_>,
    world_ref: &World,
    pos: BlockPos,
    handler_id: u32,
) -> HostResult<Result<(), String>> {
    run_owned_task(ctx, TaskTarget::Region(world_ref, pos), handler_id).await
}

/// Acquires all regions covering the horizontal rectangle from `min` to `max`.
/// The call fails if a region is missing or a nested request would deadlock.
#[api(since = "0.2.1")]
pub async fn run_area_task(
    ctx: &HostContext<'_>,
    world_ref: &World,
    min: BlockPos,
    max: BlockPos,
    handler_id: u32,
) -> HostResult<Result<(), String>> {
    run_owned_task(ctx, TaskTarget::Area(world_ref, min, max), handler_id).await
}

/// Runs the callback in the entity's current region. If the entity is removed
/// or changes regions while the call waits, the callback does not run.
#[api(since = "0.2.1")]
pub async fn run_entity_task(
    ctx: &HostContext<'_>,
    entity_ref: &Entity,
    handler_id: u32,
) -> HostResult<Result<(), String>> {
    run_owned_task(ctx, TaskTarget::Entity(entity_ref), handler_id).await
}

/// A delayed callback starts without access to any region. Use a region task
/// inside the callback to read or change blocks or entities.
///
/// Runs once after the specified number of server ticks. Pass the returned
/// task ID to `cancel-task` to cancel a pending run.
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

/// Runs `handler-id` after `delay-ticks` and every `period-ticks` thereafter.
///
/// The next run can start while the previous callback is waiting. Pass
/// the returned task ID to `cancel-task` to stop future runs.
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

/// Cancels queued runs of `task-id`. The server takes all due tasks off the
/// queue together. A callback in that batch can still run after cancellation.
#[api]
pub fn cancel_task(ctx: &HostContext<'_>, task_id: u32) -> HostResult<()> {
    let plugin = require_task_owner(ctx)?;
    plugin.cancel_task(task_id);
    Ok(())
}
