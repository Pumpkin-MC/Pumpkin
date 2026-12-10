use crate::support::controlled::{
    self, SCHEDULER_INSTANCE, ServerResource, engine, export_func, instance_funcs, is_async, load,
    owned, registered,
};
use std::sync::atomic::Ordering;
use wasmtime::component::Val;

#[test]
fn task_cancellation_import_stays_synchronous() {
    let engine = engine();
    let component = load(&engine);
    assert!(!is_async(
        &instance_funcs(&engine, &component, SCHEDULER_INSTANCE, true),
        "cancel-task"
    ));
}

#[tokio::test]
async fn delayed_and_repeating_callbacks_run() {
    let (mut store, instance) = controlled::loaded("scheduler").await;
    let state = std::sync::Arc::clone(store.data());
    let task = export_func(&mut store, &instance, "handle-task");
    store
        .run_concurrent(async |accessor| {
            for key in ["task", "task", "repeating", "repeating"] {
                task.call_concurrent(
                    accessor,
                    &[
                        Val::U32(registered(&state, key)),
                        owned::<ServerResource>(accessor),
                    ],
                    &mut [],
                )
                .await
                .expect("task");
            }
        })
        .await
        .expect("scheduled callbacks");
    assert_eq!(
        *state.calls.lock().expect("calls"),
        [
            "fixture task ran",
            "fixture repeating task ran",
            "fixture repeating task ran"
        ]
    );
}

#[tokio::test]
async fn cancellation_releases_scheduled_closures() {
    let state = controlled::exercise("scheduler-cancel").await;
    assert_eq!(state.cancelled_tasks.load(Ordering::SeqCst), 2);
}
