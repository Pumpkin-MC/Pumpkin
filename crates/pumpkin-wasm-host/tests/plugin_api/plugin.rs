use crate::support::controlled::{self, ContextResource, engine, export_func, load, owned};
use std::sync::atomic::Ordering;
use wasmtime::component::{Val, types::ComponentItem};

const ASYNC_CALLBACKS: [&str; 13] = [
    "on-load",
    "on-unload",
    "handle-event",
    "handle-command",
    "handle-command-suggestion",
    "handle-task",
    "handle-ipc-message",
    "handle-ai-goal-can-start",
    "handle-ai-goal-should-continue",
    "handle-ai-goal-start",
    "handle-ai-goal-tick",
    "handle-ai-goal-stop",
    "handle-generate-phase",
];

#[test]
fn component_declares_the_mixed_v0_2_world() {
    let engine = engine();
    let component = load(&engine);
    let ty = component.component_type();

    for name in ASYNC_CALLBACKS {
        let export = ty.get_export(&engine, name).map(|export| export.ty);
        assert!(
            matches!(export, Some(ComponentItem::ComponentFunc(func)) if func.async_()),
            "{name} should be an async export"
        );
    }

    // Event edits use the borrowed resource; the callback has no return value.
    let handle_event = ty
        .get_export(&engine, "handle-event")
        .map(|export| export.ty);
    assert!(
        matches!(handle_event, Some(ComponentItem::ComponentFunc(func)) if func.results().len() == 0),
        "handle-event should return nothing"
    );

    let init = ty
        .get_export(&engine, "init-plugin")
        .map(|export| export.ty);
    assert!(
        matches!(init, Some(ComponentItem::ComponentFunc(func)) if !func.async_()),
        "bootstrap initialization should stay synchronous"
    );
}

#[tokio::test]
async fn lifecycle_callbacks_load_and_unload_the_guest() {
    let (mut store, instance) = controlled::loaded("").await;
    let state = std::sync::Arc::clone(store.data());
    let unload = export_func(&mut store, &instance, "on-unload");
    store
        .run_concurrent(async |accessor| {
            let mut result = [Val::Bool(false)];
            unload
                .call_concurrent(accessor, &[owned::<ContextResource>(accessor)], &mut result)
                .await
                .expect("unload");
            assert!(matches!(&result[0], Val::Result(Ok(None))));
        })
        .await
        .expect("unload callback");
    assert_eq!(state.cancelled_tasks.load(Ordering::SeqCst), 1);
}
