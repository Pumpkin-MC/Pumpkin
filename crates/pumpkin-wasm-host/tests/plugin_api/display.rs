use crate::support::controlled;

#[tokio::test]
async fn transformation_builders_preserve_scale() {
    controlled::exercise("display").await;
}
