use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashSet};
use std::sync::{Arc, Mutex, Weak, atomic::Ordering as AtomicOrdering};

use crate::ownership::ResourceOwner;
use crate::plugin::WasmPlugin;
use crate::runtime::guest_exports;
use pumpkin_core::server::Server;
use pumpkin_plugin_host::scheduler::{TaskFuture, TaskOwner, TaskTarget};

pub type TaskId = u32;

pub struct ScheduledTask {
    pub id: TaskId,
    pub plugin: Arc<WasmPlugin>,
    pub handler_id: u32,
    pub next_tick: u64,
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

    pub fn cancel_task(&self, id: TaskId) {
        self.cancelled_tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id);
    }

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

    /// Queues a repeating task for its next run, unless its plugin has been disabled in the meantime.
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
                let server_resource = guest.with(|mut store| store.data_mut().add(server))?;
                // The guest owns this resource and may drop it before reusing its slot.
                instance
                    .call_handle_task(&mut guest, handler_id, server_resource)
                    .await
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
            tracing::error!(handler_id, %error, "Wasm scheduled task failed");
        }
    });
}

impl From<TaskTarget<'_>> for ResourceOwner {
    fn from(target: TaskTarget<'_>) -> Self {
        match target {
            TaskTarget::Region(world, pos) => Self::block(world, pos.into()),
            TaskTarget::Area(world, min, max) => Self::area(world, min.into(), max.into()),
            TaskTarget::Entity(entity) => Self::entity(entity),
        }
    }
}

impl TaskOwner for WasmPlugin {
    fn run_owned_task(
        self: Arc<Self>,
        server: Arc<Server>,
        target: TaskTarget<'_>,
        handler_id: u32,
    ) -> TaskFuture {
        let owner = ResourceOwner::from(target);
        Box::pin(async move {
            owner
                .run(Box::pin(call_task(server, self, handler_id)))
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn schedule_delayed_task(
        self: Arc<Self>,
        handler_id: u32,
        delay_ticks: u64,
        current_tick: u64,
    ) -> u32 {
        let task_scheduler = Arc::clone(&self.task_scheduler);
        task_scheduler.schedule_delayed_task(self, handler_id, delay_ticks, current_tick)
    }

    fn schedule_repeating_task(
        self: Arc<Self>,
        handler_id: u32,
        delay_ticks: u64,
        period_ticks: u64,
        current_tick: u64,
    ) -> u32 {
        let task_scheduler = Arc::clone(&self.task_scheduler);
        task_scheduler.schedule_repeating_task(
            self,
            handler_id,
            delay_ticks,
            period_ticks,
            current_tick,
        )
    }

    fn cancel_task(&self, task_id: u32) {
        self.task_scheduler.cancel_task(task_id);
    }
}
