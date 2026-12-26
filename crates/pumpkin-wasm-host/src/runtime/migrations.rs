//! Adapters that keep released plugin APIs behaving as they did.

use pumpkin_core::plugin::block::block_drop_item::BlockDropItemEvent;
use wasmtime::component::Resource;

use crate::{
    events::{CleanupEvent, set_event_inner},
    pumpkin::plugin::event::{BlockDropItemEvent as WitBlockDropItemEvent, Event},
    state::PluginHostState,
};

/// v0.2 handlers can only cancel this event, so the returned items are released unread.
#[allow(
    dead_code,
    reason = "called by the generated v0.2 imports, which the runtime does not register yet"
)]
#[expect(
    clippy::needless_pass_by_value,
    reason = "generated imports pass owned resource handles"
)]
pub fn v0_2_set_block_drop_item(
    state: &mut PluginHostState,
    event: Resource<Event>,
    data: WitBlockDropItemEvent,
) -> wasmtime::Result<Result<(), ()>> {
    set_event_inner(
        state,
        &event,
        data,
        |event: &mut BlockDropItemEvent, data, state| {
            data.cleanup_event(state);
            event.cancelled = data.cancelled;
            Ok(())
        },
    )
}
