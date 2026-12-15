use crate::support::protocol::{PROTECTED_BLOCK, position, positions};
use pumpkin_plugin_api::Context;
use pumpkin_plugin_api::events::{BlockPistonExtendEvent, BlockPistonRetractEvent};
use serde_json::json;

world_event!(
    BlockPistonExtendEvent,
    data,
    mode,
    json!({"pos": position(&data.block_pos), "direction": data.direction, "blocks": positions(&data.blocks)}),
    {}
);

world_event!(
    BlockPistonRetractEvent,
    data,
    mode,
    json!({"pos": position(&data.block_pos), "direction": data.direction, "blocks": positions(&data.blocks)}),
    {
        if mode == "protect-block" {
            let protected = *PROTECTED_BLOCK.lock().unwrap();
            data.cancelled = data
                .blocks
                .iter()
                .any(|pos| Some(position(pos)) == protected);
        }
    }
);
pub(crate) fn register(context: &Context) {
    register_events!(context; BlockPistonExtendEvent, BlockPistonRetractEvent);
}
