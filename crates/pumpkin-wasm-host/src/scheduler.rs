use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

use pumpkin_core::server::Server;
use pumpkin_wasm_host_common::{
    plugin::PluginApiVersion,
    scheduler::{ScheduledTask, TaskScheduler},
};

use crate::runtime::guest_exports;
#[cfg(not(feature = "v0_2"))]
use crate::runtime::v0_2_disabled;

/// Runs the plugin tasks that are due on this tick.
pub fn tick(scheduler: &TaskScheduler, server: &Arc<Server>) {
    let current_tick = server.tick_count.load(Ordering::Relaxed) as u64;
    for task in scheduler.take_due_tasks(current_tick) {
        // Missed periods coalesce rather than accumulating guest calls.
        if let Some(permit) = Flight::acquire(&task.in_flight) {
            run_task(server, &task, permit);
        }
        scheduler.reschedule(task, current_tick);
    }
}

// Own the permit in the future, including before its first poll. Drop releases
// it on completion, error, panic or cancellation of the submitted future.
struct Flight(Arc<AtomicBool>);
impl Flight {
    fn acquire(flag: &Arc<AtomicBool>) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok().map(|_| Self(Arc::clone(flag)))
    }
}
impl Drop for Flight {
    fn drop(&mut self) { self.0.store(false, Ordering::Release); }
}

fn run_task(server: &Arc<Server>, task: &ScheduledTask, permit: Flight) {
    let plugin = task.plugin.clone();
    let handler_id = task.handler_id;
    let server_clone = server.clone();

    server.spawn_task(async move {
        let _permit = permit;
        let plugin_instance = plugin.plugin_instance.clone();
        let api_version = plugin.api_version;
        if let Err(error) = plugin
            .store
            .call_guest(move |mut guest| {
                Box::pin(async move {
                    match api_version {
                        PluginApiVersion::V0_1 => {
                            let instance =
                                guest_exports::<pumpkin_wasm_host_v0_1::Plugin>(&plugin_instance)?;
                            let (server_resource, server_rep) = guest.with(|mut store| {
                                let resource = store.data_mut().add(server_clone)?;
                                let rep = resource.rep();
                                Ok::<_, wasmtime::Error>((resource, rep))
                            })?;
                            let result = guest
                                .call(instance.func_handle_task(), (handler_id, server_resource))
                                .await;
                            guest.with(|mut store| {
                                let _ = store.data_mut().resource_table.delete::<Arc<Server>>(
                                    wasmtime::component::Resource::new_own(server_rep),
                                );
                            });
                            result
                        }
                        #[cfg(feature = "v0_2")]
                        PluginApiVersion::V0_2 => {
                            let instance =
                                guest_exports::<pumpkin_wasm_host_v0_2::Plugin>(&plugin_instance)?;
                            let (server_resource, server_rep) = guest.with(|mut store| {
                                let resource = store.data_mut().add(server_clone)?;
                                let rep = resource.rep();
                                Ok::<_, wasmtime::Error>((resource, rep))
                            })?;
                            let result = instance
                                .call_handle_task(&mut guest, handler_id, server_resource)
                                .await;
                            guest.with(|mut store| {
                                let _ = store.data_mut().resource_table.delete::<Arc<Server>>(
                                    wasmtime::component::Resource::new_own(server_rep),
                                );
                            });
                            result
                        }
                        #[cfg(not(feature = "v0_2"))]
                        PluginApiVersion::V0_2 => Err(v0_2_disabled()),
                    }
                })
            })
            .await
        {
            tracing::error!(handler_id, %error, "Wasm scheduled task failed");
        }
    });
}

#[cfg(test)]
mod isolation_0039_tests {
    use super::*;
    #[test]
    fn repeating_task_never_accumulates() {
        let flag = Arc::new(AtomicBool::new(false));
        let first = Flight::acquire(&flag).expect("first callback");
        for _ in 0..1000 { assert!(Flight::acquire(&flag).is_none()); }
        drop(first);
        assert!(Flight::acquire(&flag).is_some());
    }
    #[test]
    fn dropping_unpolled_future_releases_permit() {
        let flag = Arc::new(AtomicBool::new(false));
        let permit = Flight::acquire(&flag).expect("first callback");
        let future = async move { let _permit = permit; };
        drop(future);
        assert!(Flight::acquire(&flag).is_some());
    }
}
