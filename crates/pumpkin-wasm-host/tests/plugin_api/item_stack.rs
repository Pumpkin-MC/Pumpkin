use crate::support::controlled;

#[tokio::test]
async fn item_keys_and_persistent_data_round_trip() {
    controlled::exercise("item-stack").await;
}
