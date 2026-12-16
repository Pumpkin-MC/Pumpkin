use std::cmp::Ordering;
use std::sync::{Arc, Mutex, Weak, atomic::Ordering as AtomicOrdering};

use crate::plugin::WasmPlugin;
use crate::pumpkin::plugin::scheduler::{
    self, HostScheduledTask, ScheduledTask as WitScheduledTask,
};
use crate::state::PluginHostState;
use pumpkin_core::server::Server;
use std::collections::{BinaryHeap, HashSet};
use wasmtime::component::Resource;

use crate::runtime::guest_exports;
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

fn run_task(server: &Arc<Server>, task: &ScheduledTask) {
    let plugin = task.plugin.clone();
    let handler_id = task.handler_id;
    let last_run = task.period.is_none();
    let server_clone = server.clone();

    server.spawn_task(async move {
        let plugin_instance = plugin.plugin_instance.clone();
        if let Err(error) = plugin
            .store
            .call_guest(move |mut guest| {
                Box::pin(async move {
                    let instance = guest_exports::<crate::Plugin>(&plugin_instance)?;
                    let (server_resource, server_rep) = guest.with(|mut store| {
                        let resource = store.data_mut().add(server_clone)?;
                        let rep = resource.rep();
                        Ok::<_, wasmtime::Error>((resource, rep))
                    })?;
                    let result = instance
                        .call_handle_task(&mut guest, handler_id, server_resource, last_run)
                        .await;
                    guest.with(|mut store| {
                        let _ = store.data_mut().resource_table.delete::<Arc<Server>>(
                            wasmtime::component::Resource::new_own(server_rep),
                        );
                    });
                    result
                })
            })
            .await
        {
            tracing::error!(handler_id, %error, "Wasm scheduled task failed");
        }
    });
}

/// What a `scheduled-task` handle names.
pub struct ScheduledTaskHandle {
    pub task_id: TaskId,
    handler_id: u32,
}

impl HostScheduledTask for PluginHostState {
    fn cancel(&mut self, task: Resource<WitScheduledTask>) -> wasmtime::Result<()> {
        let &ScheduledTaskHandle {
            task_id,
            handler_id,
        } = self.get(&task)?;
        self.cancel_task(task_id)?;
        self.handlers.release(handler_id);
        Ok(())
    }

    fn drop(&mut self, task: Resource<WitScheduledTask>) -> wasmtime::Result<()> {
        self.drop(task)
    }
}

impl PluginHostState {
    /// Cancels the task `task_id` of this store's plugin.
    pub fn cancel_task(&mut self, task_id: TaskId) -> wasmtime::Result<()> {
        let plugin = self
            .plugin
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .ok_or_else(|| wasmtime::Error::msg("Plugin not found"))?;
        plugin.task_scheduler.cancel_task(task_id);
        Ok(())
    }
}

impl scheduler::Host for PluginHostState {
    fn schedule_delayed_task(
        &mut self,
        handler_id: u32,
        delay: u64,
    ) -> wasmtime::Result<Resource<WitScheduledTask>> {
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
        self.add(ScheduledTaskHandle {
            task_id,
            handler_id,
        })
    }

    fn schedule_repeating_task(
        &mut self,
        handler_id: u32,
        delay: u64,
        period: u64,
    ) -> wasmtime::Result<Resource<WitScheduledTask>> {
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
        self.add(ScheduledTaskHandle {
            task_id,
            handler_id,
        })
    }
}
