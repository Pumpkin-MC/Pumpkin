use crate::support::protocol::position;
use pumpkin_plugin_api::Context;
use pumpkin_plugin_api::events::{InventoryMoveItemEvent, InventoryOpenEvent};
use serde_json::json;

world_event!(
    InventoryMoveItemEvent,
    data,
    mode,
    json!({"from": position(&data.source_pos), "to": position(&data.target_pos),
        "item": data.item_id, "amount": data.item_amount}),
    {}
);

world_event!(
    InventoryOpenEvent,
    data,
    mode,
    json!({"pos": data.block_pos.as_ref().map(position), "screen": data.window_type.map(|screen| match screen {
        pumpkin_plugin_api::Screen::Generic9x3 => "generic-9x3",
        pumpkin_plugin_api::Screen::Lectern => "lectern",
        _ => "other",
    })}),
    {}
);
pub(crate) fn register(context: &Context) {
    register_events!(context; InventoryMoveItemEvent, InventoryOpenEvent);
}
