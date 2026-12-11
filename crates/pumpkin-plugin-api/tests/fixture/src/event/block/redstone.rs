use crate::event::Recorder;
use crate::support::protocol::{OBSERVATIONS, STATE_OVERRIDE, handler_mode, position};
use pumpkin_plugin_api::Context;
use pumpkin_plugin_api::events::BlockRedstoneEvent;
use pumpkin_plugin_api::{
    Server,
    events::{EventHandler, EventRef},
};
use serde_json::json;

impl EventHandler<BlockRedstoneEvent> for Recorder {
    async fn handle(&self, _server: Server, event: EventRef<'_, BlockRedstoneEvent>) {
        let mut data = event.get().expect("redstone event");
        OBSERVATIONS.lock().unwrap().push(json!({
            "kind": "BlockRedstoneEvent", "world": data.target_world.get_name(),
            "pos": position(&data.block_pos), "old": data.old_current, "new": data.new_current,
        }));
        let mode = handler_mode("BlockRedstoneEvent");
        data.cancelled = mode == "cancel";
        if mode == "hold" {
            data.new_current = data.old_current;
        } else if mode == "set-state" && data.new_current == 0 {
            let state = STATE_OVERRIDE.lock().unwrap().expect("replacement state");
            data.target_world
                .set_block_state(
                    data.block_pos,
                    state,
                    pumpkin_plugin_api::world::BlockFlags::NOTIFY_LISTENERS,
                )
                .await;
        }
        event.set(data).expect("redstone event update");
    }
}
pub(crate) fn register(context: &Context) {
    register_events!(context; BlockRedstoneEvent);
}
