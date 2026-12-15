use crate::support::protocol::{position, positions};
use pumpkin_plugin_api::{Context, events::BlockExplodeEvent};
use serde_json::json;

world_event!(
    BlockExplodeEvent,
    data,
    mode,
    json!({"pos": position(&data.block_pos), "blocks": positions(&data.affected_blocks)}),
    {
        if mode == "filter" {
            data.affected_blocks.retain(|pos| pos.x % 2 == 0);
        }
    }
);

pub(crate) fn register(context: &Context) {
    register_events!(context; BlockExplodeEvent);
}
