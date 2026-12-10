use crate::support::controlled::{self, EntityResource, ServerResource, export_func, owned};
use std::sync::atomic::Ordering;
use wasmtime::component::Val;

#[tokio::test]
async fn ai_goal_callbacks_preserve_entity_handles_after_failed_display_casts() {
    let (mut store, instance) = controlled::loaded("entity").await;
    let state = std::sync::Arc::clone(store.data());
    let mut ai = Vec::new();
    for hook in ["can-start", "should-continue", "start", "tick", "stop"] {
        ai.push(export_func(
            &mut store,
            &instance,
            &format!("handle-ai-goal-{hook}"),
        ));
    }
    store
        .run_concurrent(async |accessor| {
            let mut result = [Val::Bool(false)];
            for (index, hook) in ai.iter().enumerate() {
                let params = [
                    Val::U32(0),
                    owned::<ServerResource>(accessor),
                    owned::<EntityResource>(accessor),
                ];
                if index < 2 {
                    hook.call_concurrent(accessor, &params, &mut result)
                        .await
                        .expect("AI predicate");
                    assert_eq!(result[0], Val::Bool(index == 0));
                } else {
                    hook.call_concurrent(accessor, &params, &mut [])
                        .await
                        .expect("AI action");
                }
            }
        })
        .await
        .expect("AI callbacks");
    assert_eq!(state.cancelled_tasks.load(Ordering::SeqCst), 3);
}
