use crate::support::protocol::position;
use pumpkin_plugin_api::{Context, events::SignChangeEvent};
use serde_json::json;

world_event!(
    SignChangeEvent,
    data,
    mode,
    json!({"pos": position(&data.block_pos), "front": data.is_front_text, "lines": data.lines}),
    {
        if mode == "edit" {
            data.lines[0] = "fixture edit".into();
        }
    }
);
pub(crate) fn register(context: &Context) {
    register_events!(context; SignChangeEvent);
}
