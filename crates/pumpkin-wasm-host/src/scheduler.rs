//! Runs the callbacks that plugins register through the scheduler interface.
//!
//! A plugin can ask the host to call it on a later tick or to run a callback
//! as soon as a particular region is available.
//!
//! # Delayed and repeating tasks
//!
//! A plugin keeps its closures in a table and gives the host a handler ID.
//! [`TaskScheduler`] assigns each scheduled task a separate task ID. When the
//! task is due, the host uses the handler ID to call back into the plugin.
//! The plugin uses the task ID if it needs to cancel a future run.
//!
//! The server takes the due tasks out of the queue before starting any of
//! their callbacks. A callback can therefore schedule or cancel another task
//! without waiting for the server to release the queue.
//!
//! # Callbacks that access the world
//!
//! A plugin can request access to a position, an area, or an entity. These
//! requests bypass the timer queue. The host looks up the required regions
//! and checks the target again once it has acquired them. An entity, for
//! instance, might have moved to another world while the request waited.
//!
//! The host keeps the regions reserved until the callback returns. Waiting
//! for a database or network request inside that callback can therefore
//! delay other work in the same regions.

use std::cmp::Ordering;
use std::sync::{Arc, Mutex, Weak, atomic::Ordering as AtomicOrdering};

use crate::plugin::WasmPlugin;
use crate::pumpkin::plugin::scheduler;
use crate::pumpkin::plugin::world::{BlockPos, Entity, World};
use crate::state::PluginHostState;
use crate::{AccessorExt, ownership::ResourceOwner};
use pumpkin_core::server::Server;
use std::collections::{BinaryHeap, HashSet};
use wasmtime::component::{Accessor, HasSelf, Resource};

use crate::runtime::guest_exports;
/// Identifies a scheduled task across all of its runs.
///
/// Use this ID for cancellation. The handler ID belongs to the plugin's
/// callback table and can have the same value in several plugins.
pub type TaskId = u32;

/// One pending invocation of a plugin callback.
///
/// [`TaskScheduler::take_due_tasks`] transfers the entry to the caller.
/// After dispatch, pass it to [`TaskScheduler::reschedule`] to queue the
/// next run of a repeating task. Entries with the same `next_tick` have
/// equal priority, so their dispatch order is unspecified.
pub struct ScheduledTask {
    pub id: TaskId,
    pub plugin: Arc<WasmPlugin>,
    pub handler_id: u32,
    pub next_tick: u64,
    /// Ticks between runs, or `None` for a one-shot task.
    pub period: Option<u64>,
}

impl PartialEq for ScheduledTask {
    fn eq(&self, other: &Self) -> bool {
        self.next_tick == other.next_tick
    }
}

impl Eq for ScheduledTask {}

impl PartialOrd for ScheduledTask {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ScheduledTask {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reverse order so BinaryHeap is a min-heap
        other.next_tick.cmp(&self.next_tick)
    }
}

/// Keeps plugin tasks ordered by the server tick on which they are due.
///
/// Call [`tick`] from the server tick loop to dispatch due tasks. A repeating
/// task goes back on the queue as soon as the host starts its callback.
/// If the callback suspends, another invocation can start before it returns.
///
/// Use [`Self::disable_plugin`] when unloading a plugin. This also prevents
/// a task that has already left the queue from scheduling another run.
pub struct TaskScheduler {
    tasks: Mutex<BinaryHeap<ScheduledTask>>,
    cancelled_tasks: Mutex<HashSet<TaskId>>,
    disabled_plugins: Mutex<Vec<Weak<WasmPlugin>>>,
    next_task_id: std::sync::atomic::AtomicU32,
}

impl Default for TaskScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskScheduler {
    #[must_use]
    pub fn new() -> Self {
        Self {
            tasks: Mutex::new(BinaryHeap::new()),
            cancelled_tasks: Mutex::new(HashSet::new()),
            disabled_plugins: Mutex::new(Vec::new()),
            next_task_id: std::sync::atomic::AtomicU32::new(0),
        }
    }

    pub fn schedule_delayed_task(
        &self,
        plugin: Arc<WasmPlugin>,
        handler_id: u32,
        delay: u64,
        current_tick: u64,
    ) -> TaskId {
        let id = self.next_task_id.fetch_add(1, AtomicOrdering::SeqCst);
        let mut disabled_plugins = self
            .disabled_plugins
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if Self::is_plugin_disabled(&mut disabled_plugins, &plugin) {
            return id;
        }
        let task = ScheduledTask {
            id,
            plugin,
            handler_id,
            next_tick: current_tick + delay,
            period: None,
        };
        self.tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(task);
        id
    }

    pub fn schedule_repeating_task(
        &self,
        plugin: Arc<WasmPlugin>,
        handler_id: u32,
        delay: u64,
        period: u64,
        current_tick: u64,
    ) -> TaskId {
        let id = self.next_task_id.fetch_add(1, AtomicOrdering::SeqCst);
        let mut disabled_plugins = self
            .disabled_plugins
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if Self::is_plugin_disabled(&mut disabled_plugins, &plugin) {
            return id;
        }
        let task = ScheduledTask {
            id,
            plugin,
            handler_id,
            next_tick: current_tick + delay,
            period: Some(period),
        };
        self.tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(task);
        id
    }

    /// Marks a task so that [`Self::take_due_tasks`] skips its next run.
    ///
    /// The queue checks this mark when the task reaches the front. A callback
    /// that has already started can continue running.
    pub fn cancel_task(&self, id: TaskId) {
        self.cancelled_tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id);
    }

    /// Removes queued tasks and stops accepting new ones from this plugin instance.
    ///
    /// A reloaded plugin has a new identity, even if its name is unchanged.
    pub fn disable_plugin(&self, plugin: &Arc<WasmPlugin>) {
        let mut disabled_plugins = self
            .disabled_plugins
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !Self::is_plugin_disabled(&mut disabled_plugins, plugin) {
            disabled_plugins.push(Arc::downgrade(plugin));
        }

        self.tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|task| !Arc::ptr_eq(&task.plugin, plugin));
    }

    fn is_plugin_disabled(
        disabled_plugins: &mut Vec<Weak<WasmPlugin>>,
        plugin: &Arc<WasmPlugin>,
    ) -> bool {
        disabled_plugins.retain(|entry| entry.strong_count() > 0);
        let plugin = Arc::downgrade(plugin);
        disabled_plugins
            .iter()
            .any(|entry| Weak::ptr_eq(entry, &plugin))
    }

    /// Pops the tasks due at `current_tick`, leaving out cancelled ones and those of disabled plugins.
    pub fn take_due_tasks(&self, current_tick: u64) -> Vec<ScheduledTask> {
        let mut tasks_to_run = Vec::new();

        {
            let mut tasks = self
                .tasks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut cancelled = self
                .cancelled_tasks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);

            while let Some(task) = tasks.peek() {
                if task.next_tick > current_tick {
                    break;
                }

                let Some(task) = tasks.pop() else {
                    break;
                };
                if cancelled.remove(&task.id) {
                    continue;
                }

                tasks_to_run.push(task);
            }
        }

        let mut disabled_plugins = self
            .disabled_plugins
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        tasks_to_run.retain(|task| !Self::is_plugin_disabled(&mut disabled_plugins, &task.plugin));
        tasks_to_run
    }

    /// Queues the next run relative to `current_tick`, the tick that dispatched
    /// the callback. One-shot tasks and tasks from disabled plugins are dropped.
    pub fn reschedule(&self, mut task: ScheduledTask, current_tick: u64) {
        let Some(period) = task.period else {
            return;
        };
        task.next_tick = current_tick + period;
        let mut disabled_plugins = self
            .disabled_plugins
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !Self::is_plugin_disabled(&mut disabled_plugins, &task.plugin) {
            self.tasks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(task);
        }
    }
}

/// Runs the plugin tasks that are due on this tick.
pub fn tick(scheduler: &TaskScheduler, server: &Arc<Server>) {
    let current_tick = server.tick_count.load(AtomicOrdering::Relaxed) as u64;
    for task in scheduler.take_due_tasks(current_tick) {
        run_task(server, &task);
        scheduler.reschedule(task, current_tick);
    }
}

async fn call_task(
    server: Arc<Server>,
    plugin: Arc<WasmPlugin>,
    handler_id: u32,
) -> wasmtime::Result<()> {
    let plugin_instance = plugin.plugin_instance.clone();
    plugin
        .store
        .call_guest(move |mut guest| {
            Box::pin(async move {
                let instance = guest_exports::<crate::Plugin>(&plugin_instance)?;
                let (server_resource, server_rep) = guest.with(|mut store| {
                    let resource = store.data_mut().add(server)?;
                    let rep = resource.rep();
                    Ok::<_, wasmtime::Error>((resource, rep))
                })?;
                let result = instance
                    .call_handle_task(&mut guest, handler_id, server_resource)
                    .await;
                guest.with(|mut store| {
                    store.data_mut().discard_to_be_removed(&Resource::<
                        crate::pumpkin::plugin::server::Server,
                    >::new_own(
                        server_rep
                    ));
                });
                result
            })
        })
        .await
}

fn run_task(server: &Arc<Server>, task: &ScheduledTask) {
    let server = server.clone();
    let plugin = task.plugin.clone();
    let handler_id = task.handler_id;
    server.clone().spawn_task(async move {
        if let Err(error) = call_task(server, plugin, handler_id).await {
            tracing::error!("Scheduled task {handler_id} failed: {error}");
        }
    });
}

#[pumpkin_macros::owner_access]
impl scheduler::HostWithStore<PluginHostState> for HasSelf<PluginHostState> {
    #[owner_unchecked]
    async fn run_region_task(
        accessor: &Accessor<PluginHostState, Self>,
        world_ref: Resource<World>,
        pos: BlockPos,
        handler_id: u32,
    ) -> wasmtime::Result<Result<(), String>> {
        let world = accessor.with(|mut host| host.get().get_unchecked(&world_ref).cloned())?;
        let owner = ResourceOwner::block(
            &world,
            pumpkin_util::math::position::BlockPos::new(pos.x, pos.y, pos.z),
        );
        run_owned_task(accessor, owner, handler_id).await
    }

    #[owner_unchecked]
    async fn run_area_task(
        accessor: &Accessor<PluginHostState, Self>,
        world_ref: Resource<World>,
        min: BlockPos,
        max: BlockPos,
        handler_id: u32,
    ) -> wasmtime::Result<Result<(), String>> {
        let world = accessor.with(|mut host| host.get().get_unchecked(&world_ref).cloned())?;
        let owner = ResourceOwner::area(
            &world,
            pumpkin_util::math::position::BlockPos::new(min.x, min.y, min.z),
            pumpkin_util::math::position::BlockPos::new(max.x, max.y, max.z),
        );
        run_owned_task(accessor, owner, handler_id).await
    }

    #[owner_unchecked]
    async fn run_entity_task(
        accessor: &Accessor<PluginHostState, Self>,
        entity_ref: Resource<Entity>,
        handler_id: u32,
    ) -> wasmtime::Result<Result<(), String>> {
        let entity = accessor.with(|mut host| host.get().get_unchecked(&entity_ref).cloned())?;
        run_owned_task(accessor, ResourceOwner::entity(&entity), handler_id).await
    }
}

// ASYNC: Both acquiring the regions and calling back into the plugin can suspend.
async fn run_owned_task(
    accessor: &Accessor<PluginHostState, HasSelf<PluginHostState>>,
    owner: ResourceOwner,
    handler_id: u32,
) -> wasmtime::Result<Result<(), String>> {
    let plugin = crate::active_plugin(accessor)?;
    let server = accessor.server()?;
    let result = Box::pin(crate::in_active_context(
        accessor,
        owner.run(Box::pin(call_task(server, plugin, handler_id))),
    ))
    .await?;
    Ok(result.map_err(|error| error.to_string()))
}

#[pumpkin_macros::owner_access]
impl scheduler::Host for PluginHostState {
    fn schedule_delayed_task(&mut self, handler_id: u32, delay: u64) -> wasmtime::Result<u32> {
        let plugin = self
            .plugin
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .ok_or_else(|| wasmtime::Error::msg("Plugin not found"))?;
        let server = self
            .server
            .as_ref()
            .ok_or_else(|| wasmtime::Error::msg("Server not found"))?;
        let tick_count = server.tick_count.load(AtomicOrdering::Relaxed) as u64;
        let task_scheduler = Arc::clone(&plugin.task_scheduler);
        let task_id = task_scheduler.schedule_delayed_task(plugin, handler_id, delay, tick_count);
        Ok(task_id)
    }

    fn schedule_repeating_task(
        &mut self,
        handler_id: u32,
        delay: u64,
        period: u64,
    ) -> wasmtime::Result<u32> {
        let plugin = self
            .plugin
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .ok_or_else(|| wasmtime::Error::msg("Plugin not found"))?;
        let server = self
            .server
            .as_ref()
            .ok_or_else(|| wasmtime::Error::msg("Server not found"))?;
        let tick_count = server.tick_count.load(AtomicOrdering::Relaxed) as u64;
        let task_scheduler = Arc::clone(&plugin.task_scheduler);
        let task_id =
            task_scheduler.schedule_repeating_task(plugin, handler_id, delay, period, tick_count);
        Ok(task_id)
    }

    fn cancel_task(&mut self, task_id: u32) -> wasmtime::Result<()> {
        let plugin = self
            .plugin
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .ok_or_else(|| wasmtime::Error::msg("Plugin not found"))?;
        plugin.task_scheduler.cancel_task(task_id);
        Ok(())
    }
}
