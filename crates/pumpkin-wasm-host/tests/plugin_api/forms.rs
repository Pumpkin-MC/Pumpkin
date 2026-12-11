use crate::support::controlled;

#[tokio::test]
async fn form_builders_parse_the_expected_response() {
    controlled::exercise("forms").await;
}
