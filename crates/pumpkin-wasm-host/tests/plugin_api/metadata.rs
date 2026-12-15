use crate::support::controlled::{self, METADATA_INSTANCE, engine, instance_funcs, is_async, load};
use wasmtime::component::Val;

#[test]
fn metadata_export_stays_synchronous() {
    let engine = engine();
    let component = load(&engine);
    assert!(!is_async(
        &instance_funcs(&engine, &component, METADATA_INSTANCE, false),
        "get-metadata"
    ));
}

#[tokio::test]
async fn metadata_returns_the_fixture_snapshot() {
    let engine = engine();
    let component = load(&engine);
    let (mut store, instance) =
        controlled::instantiate(&engine, &component, controlled::State::default()).await;
    let init = controlled::export_func(&mut store, &instance, "init-plugin");
    let metadata =
        controlled::interface_func(&mut store, &instance, METADATA_INSTANCE, "get-metadata");
    store
        .run_concurrent(async |accessor| {
            init.call_concurrent(accessor, &[], &mut [])
                .await
                .expect("init");
            let mut result = [Val::Bool(false)];
            metadata
                .call_concurrent(accessor, &[], &mut result)
                .await
                .expect("metadata");
            let name = ("name".to_string(), Val::String("fixture".into()));
            assert!(
                matches!(&result[0], Val::Record(fields) if fields.first() == Some(&name)),
                "metadata should start with the fixture name"
            );
        })
        .await
        .expect("metadata callback");
}
