use crate::support::controlled::{self, GAMETEST_INSTANCE, engine, instance_funcs, is_async, load};

#[test]
fn callbacks_keep_their_declared_sync_and_async_signatures() {
    let engine = engine();
    let component = load(&engine);
    let funcs = instance_funcs(&engine, &component, GAMETEST_INSTANCE, false);
    assert!(is_async(&funcs, "invoke-async-test"));
    for sync in [
        "invoke-void",
        "invoke-test",
        "invoke-block-predicate",
        "invoke-entity-predicate",
    ] {
        assert!(!is_async(&funcs, sync), "{sync} should stay synchronous");
    }
}

#[tokio::test]
async fn callback_registration_runs_in_the_guest() {
    controlled::exercise("gametest").await;
}
