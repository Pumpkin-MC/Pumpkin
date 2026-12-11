use crate::support::controlled;

#[tokio::test]
async fn recipe_helpers_use_the_host_interface() {
    let state = controlled::exercise("recipe").await;
    assert_eq!(*state.calls.lock().expect("calls"), ["recipe"]);
}
