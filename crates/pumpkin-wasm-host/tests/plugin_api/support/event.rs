use super::production::Fixture;
use serde_json::Value;

macro_rules! check_event {
    ($fixture:expr, $world:expr, $expected:expr, $event:expr, $kind:literal, $fields:expr) => {{
        let result = ($fixture).fire($event);
        assert!(result.cancelled, "{} was not cancelled by the guest", $kind);
        let mut row = $fields;
        row["kind"] = serde_json::json!($kind);
        row["world"] = serde_json::json!(($world).get_world_name());
        $expected.push(row);
    }};
}
pub(crate) use check_event;

pub(crate) async fn assert_observations(fixture: &Fixture, expected: &[Value]) {
    let observed = fixture.observations().await;
    assert_eq!(
        observed.len(),
        expected.len(),
        "missing or unexpected guest callbacks"
    );
    for (observed, expected) in observed.iter().zip(expected) {
        assert_eq!(observed, expected, "guest payload for {}", expected["kind"]);
    }
}
