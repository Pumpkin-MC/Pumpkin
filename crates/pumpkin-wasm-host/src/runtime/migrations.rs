use super::v0_2_event;
use crate::{
    pumpkin::plugin::event::{Event, HostEvent},
    state::PluginHostState,
};
use wasmtime::component::Resource;

pub(super) fn get_legacy_chunk_load(
    state: &mut PluginHostState,
    event: Resource<Event>,
) -> wasmtime::Result<Result<v0_2_event::ChunkLoadEvent, ()>> {
    Ok(
        HostEvent::get_chunk_load(state, event)?.map(|data| v0_2_event::ChunkLoadEvent {
            target_world: data.target_world,
            chunk_x: data.chunk_x,
            chunk_z: data.chunk_z,
            cancelled: false,
        }),
    )
}

pub(super) fn set_legacy_chunk_load(
    state: &mut PluginHostState,
    event: Resource<Event>,
    data: v0_2_event::ChunkLoadEvent,
) -> wasmtime::Result<Result<(), ()>> {
    // Notifications ignore legacy cancellation and edits, while consuming the owned world handle.
    HostEvent::set_chunk_load(
        state,
        event,
        crate::pumpkin::plugin::event::ChunkLoadEvent {
            target_world: data.target_world,
            chunk_x: data.chunk_x,
            chunk_z: data.chunk_z,
        },
    )
}

pub(super) fn get_legacy_chunk_unload(
    state: &mut PluginHostState,
    event: Resource<Event>,
) -> wasmtime::Result<Result<v0_2_event::ChunkUnloadEvent, ()>> {
    Ok(
        HostEvent::get_chunk_unload(state, event)?.map(|data| v0_2_event::ChunkUnloadEvent {
            chunk_x: data.chunk_x,
            chunk_z: data.chunk_z,
            cancelled: false,
        }),
    )
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "The historical WIT adapter receives an owned payload"
)]
pub(super) fn set_legacy_chunk_unload(
    state: &mut PluginHostState,
    event: Resource<Event>,
    data: v0_2_event::ChunkUnloadEvent,
) -> wasmtime::Result<Result<(), ()>> {
    HostEvent::set_chunk_unload(
        state,
        event,
        crate::pumpkin::plugin::event::ChunkUnloadEvent {
            chunk_x: data.chunk_x,
            chunk_z: data.chunk_z,
        },
    )
}
