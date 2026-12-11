use crate::support::controlled::{
    self, ArgsResource, SenderResource, ServerResource, export_func, owned, registered,
};
use wasmtime::component::Val;

#[tokio::test]
async fn registered_handlers_execute_and_suggest() {
    let (mut store, instance) = controlled::loaded("command").await;
    let state = std::sync::Arc::clone(store.data());
    let command = export_func(&mut store, &instance, "handle-command");
    let suggest = export_func(&mut store, &instance, "handle-command-suggestion");
    store
        .run_concurrent(async |accessor| {
            let mut result = [Val::Bool(false)];
            command
                .call_concurrent(
                    accessor,
                    &[
                        Val::U32(registered(&state, "command")),
                        owned::<SenderResource>(accessor),
                        owned::<ServerResource>(accessor),
                        owned::<ArgsResource>(accessor),
                    ],
                    &mut result,
                )
                .await
                .expect("command");
            assert_eq!(result[0], Val::Result(Ok(Some(Box::new(Val::S32(1))))));
            let request = Val::Record(vec![
                ("input".into(), Val::String("fixture f".into())),
                ("cursor".into(), Val::U32(9)),
                ("start".into(), Val::U32(8)),
                ("remaining".into(), Val::String("f".into())),
            ]);
            suggest
                .call_concurrent(
                    accessor,
                    &[
                        Val::U32(registered(&state, "suggestion")),
                        owned::<SenderResource>(accessor),
                        owned::<ServerResource>(accessor),
                        request,
                    ],
                    &mut result,
                )
                .await
                .expect("suggestions");
            assert!(matches!(&result[0], Val::Record(fields)
                if fields[0].1 == Val::U32(8) && fields[1].1 == Val::U32(1)));
        })
        .await
        .expect("command callbacks");
}
