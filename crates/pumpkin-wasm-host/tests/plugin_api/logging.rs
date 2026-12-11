use crate::support::controlled;

#[tokio::test]
async fn logging_helpers_use_the_host_interface() {
    let state = controlled::exercise("logging").await;
    assert_eq!(*state.calls.lock().expect("calls"), ["tracing"]);
}
