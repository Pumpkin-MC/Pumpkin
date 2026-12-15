use crate::support::protocol::position;
use pumpkin_plugin_api::Context;
use pumpkin_plugin_api::events::{
    BlockBreakEvent, BlockDestroyEvent, BlockFadeEvent, BlockFormEvent, BlockFromToEvent,
    BlockPhysicsEvent, SpongeAbsorbEvent,
};
use serde_json::json;

pub mod piston;
pub mod redstone;
pub mod sign;

world_event!(
    BlockBreakEvent,
    data,
    mode,
    json!({"pos": position(&data.block_pos), "block": data.block, "player": data.player.is_some()}),
    {}
);

world_event!(
    BlockDestroyEvent,
    data,
    mode,
    json!({"pos": position(&data.block_pos), "block": data.block, "should_drop": data.should_drop}),
    {
        if mode == "no-drops" {
            data.should_drop = false;
        }
    }
);

world_event!(
    BlockFromToEvent,
    data,
    mode,
    json!({"from": position(&data.from_pos), "to": position(&data.to_pos)}),
    {}
);

world_event!(
    BlockFormEvent,
    data,
    mode,
    json!({"pos": position(&data.block_pos)}),
    {}
);

world_event!(
    BlockFadeEvent,
    data,
    mode,
    json!({"pos": position(&data.block_pos)}),
    {}
);

world_event!(
    BlockPhysicsEvent,
    data,
    mode,
    json!({"pos": position(&data.block_pos), "changed": position(&data.changed_pos)}),
    {}
);

world_event!(
    SpongeAbsorbEvent,
    data,
    mode,
    json!({"pos": position(&data.block_pos)}),
    {}
);

pub mod explosion;

pub(crate) fn register(context: &Context) {
    explosion::register(context);
    register_events!(context; BlockBreakEvent, BlockDestroyEvent, BlockFromToEvent, BlockFormEvent, BlockFadeEvent, BlockPhysicsEvent, SpongeAbsorbEvent);
    sign::register(context);
    piston::register(context);
    redstone::register(context);
}
