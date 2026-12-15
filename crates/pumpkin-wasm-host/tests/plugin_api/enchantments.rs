use crate::support::controlled;

#[tokio::test]
async fn enchantments_helpers_use_the_host_interface() {
    let state = controlled::exercise("enchantments").await;
    assert_eq!(*state.calls.lock().expect("calls"), ["enchantment"]);
}
