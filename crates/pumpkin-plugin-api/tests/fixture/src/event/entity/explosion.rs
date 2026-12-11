use crate::support::protocol::positions;
use pumpkin_plugin_api::{Context, events::EntityExplodeEvent};
use serde_json::json;

world_event!(
    EntityExplodeEvent,
    data,
    mode,
    json!({"entity": data.entity_id, "blocks": positions(&data.affected_blocks)}),
    {
        if mode == "filter" {
            data.affected_blocks.retain(|pos| pos.x % 2 == 0);
        }
    }
);

pub(crate) fn register(context: &Context) {
    register_events!(context; EntityExplodeEvent);
}
