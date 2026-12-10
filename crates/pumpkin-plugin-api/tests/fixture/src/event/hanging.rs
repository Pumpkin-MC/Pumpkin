use crate::support::protocol::position;
use pumpkin_plugin_api::Context;
use pumpkin_plugin_api::events::{
    HangingBreakByEntityEvent, HangingBreakEvent, HangingPlaceEvent,
};
use serde_json::json;

world_event!(
    HangingBreakEvent,
    data,
    mode,
    json!({"entity": data.entity_id, "remover": data.remover_entity_id}),
    {}
);

world_event!(
    HangingBreakByEntityEvent,
    data,
    mode,
    json!({"entity": data.entity_id, "remover": data.remover_entity_id}),
    {}
);

world_event!(
    HangingPlaceEvent,
    data,
    mode,
    json!({"entity": data.entity_id, "pos": position(&data.block_pos), "face": data.block_face}),
    {}
);
pub(crate) fn register(context: &Context) {
    register_events!(context; HangingBreakEvent, HangingBreakByEntityEvent, HangingPlaceEvent);
}
