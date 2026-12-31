use std::sync::Arc;

use pumpkin_data::{Block, entity::EntityType};
use pumpkin_inventory::screen_handler::ClickType;
use wasmtime::component::Resource;

use crate::pumpkin::{
    self,
    plugin::event::{Event as WasmEvent, EventType},
};
use crate::{plugin::WasmPlugin, state::PluginHostState};
use pumpkin_core::{
    plugin::{BoxFuture, DynEventHandler, EventPriority, HandlerFailed, Payload, QueuedEvent},
    server::Server,
};

pub mod cleanup;
pub mod dialog;
pub mod enchantment;
mod login;
pub mod server;
pub mod world;

pub use cleanup::*;

fn map_event_resources<I: Iterator, T: CleanupEvent>(
    state: &mut PluginHostState,
    values: I,
    mut add: impl FnMut(&mut PluginHostState, I::Item) -> wasmtime::Result<T>,
) -> wasmtime::Result<Vec<T>> {
    let mut handles = Vec::with_capacity(values.size_hint().0);
    for value in values {
        match add(state, value) {
            Ok(handle) => handles.push(handle),
            Err(error) => {
                handles.cleanup_event(state);
                return Err(error);
            }
        }
    }
    Ok(handles)
}

fn consume_event_resources<T: CleanupEvent, V>(
    state: &mut PluginHostState,
    handles: Vec<T>,
    mut take: impl FnMut(&mut PluginHostState, T) -> wasmtime::Result<V>,
) -> wasmtime::Result<Vec<V>> {
    let mut values = Vec::with_capacity(handles.len());
    let mut handles = handles.into_iter();
    while let Some(handle) = handles.next() {
        match take(state, handle) {
            Ok(value) => values.push(value),
            Err(error) => {
                for remaining in handles {
                    remaining.cleanup_event(state);
                }
                return Err(error);
            }
        }
    }
    Ok(values)
}

fn take_event_resource<T: crate::state::FromResource>(
    state: &mut PluginHostState,
    resource: Resource<T>,
) -> wasmtime::Result<T::Internal> {
    if !resource.owned() {
        return Err(wasmtime::Error::msg("expected an owned event resource"));
    }
    // ResourceTable::delete removes the entry before checking its type.
    state.get(&resource)?;
    state.take(resource)
}

fn take_event(
    state: &mut PluginHostState,
    event: &Resource<WasmEvent>,
) -> wasmtime::Result<QueuedEvent> {
    state
        .get_mut(event)?
        .take()
        .ok_or_else(|| wasmtime::Error::msg("event resource is empty"))
}

fn get_event_inner<E: Payload + 'static, W: CleanupEvent>(
    state: &mut PluginHostState,
    event: &Resource<WasmEvent>,
    read: fn(&E, &mut PluginHostState) -> wasmtime::Result<W>,
) -> wasmtime::Result<Result<W, ()>> {
    let handle = take_event(state, event)?;

    let result = handle
        .read::<E>()
        .map_or_else(|| Ok(Err(())), |value| read(value, state).map(Ok));

    match state.get_mut(event) {
        Ok(slot) => {
            if slot.is_some() {
                if let Ok(Ok(data)) = result {
                    data.cleanup_event(state);
                }
                return Err(wasmtime::Error::msg("event resource isn't empty"));
            }
            slot.replace(handle);
        }
        Err(error) => {
            if let Ok(Ok(data)) = result {
                data.cleanup_event(state);
            }
            return Err(error);
        }
    }

    result
}

pub(crate) fn set_event_inner<E: Payload + 'static, W: CleanupEvent>(
    state: &mut PluginHostState,
    event: &Resource<WasmEvent>,
    data: W,
    write: fn(&mut E, W, &mut PluginHostState) -> wasmtime::Result<()>,
) -> wasmtime::Result<Result<(), ()>> {
    let mut handle = match take_event(state, event) {
        Ok(handle) => handle,
        Err(error) => {
            data.cleanup_event(state);
            return Err(error);
        }
    };

    let result = if let Some(value) = handle.write::<E>() {
        write(value, data, state).map(Ok)
    } else {
        data.cleanup_event(state);
        Ok(Err(()))
    };

    match state.get_mut(event) {
        Ok(slot) => {
            if slot.is_some() {
                return Err(wasmtime::Error::msg("event resource isn't empty"));
            }
            slot.replace(handle);
        }
        Err(error) => {
            return Err(error);
        }
    }

    result
}

macro_rules! impl_event_getter_setter {
    ($event_type:path, $getter:ident, $setter:ident) => {
        fn $getter(
            &mut self,
            event: Resource<WasmEvent>,
        ) -> wasmtime::Result<Result<<$event_type as ToFromWasmEvent>::Wit, ()>> {
            get_event_inner(self, &event, <$event_type>::to_wasm_event)
        }

        fn $setter(
            &mut self,
            event: Resource<pumpkin::plugin::event::Event>,
            data: <$event_type as ToFromWasmEvent>::Wit,
        ) -> wasmtime::Result<Result<(), ()>> {
            set_event_inner(self, &event, data, <$event_type>::apply_wasm_event)
        }
    };
    ($event_type:path, $getter:ident, $setter:ident, $record:ident) => {
        fn $getter(
            &mut self,
            event: Resource<WasmEvent>,
        ) -> wasmtime::Result<Result<pumpkin::plugin::event::$record, ()>> {
            get_event_inner(
                self,
                &event,
                <$event_type as EventExtension<pumpkin::plugin::event::$record>>::to_wasm_extension,
            )
        }

        fn $setter(
            &mut self,
            event: Resource<pumpkin::plugin::event::Event>,
            data: pumpkin::plugin::event::$record,
        ) -> wasmtime::Result<Result<(), ()>> {
            if !<$event_type as EventExtension<pumpkin::plugin::event::$record>>::WRITABLE {
                data.cleanup_event(self);
                return Ok(Err(()));
            }
            set_event_inner(
                self,
                &event,
                data,
                <$event_type as EventExtension<pumpkin::plugin::event::$record>>::apply_wasm_extension,
            )
        }
    };
}

// Keep dispatch names and resource accessors tied to the same core payload.
macro_rules! host_events {
    ($($variant:ident => $payload:path, $getter:ident, $setter:ident, $record:ident { $($field:ident),* }
        $(+ $ext_getter:ident, $ext_setter:ident, $ext_record:ident { $($ext_field:ident),* })*;)*) => {
        $(
            impl CleanupEvent for pumpkin::plugin::event::$record {
                fn cleanup_event(&self, _state: &mut PluginHostState) {
                    $(self.$field.cleanup_event(_state);)*
                }
            }
            $(
                impl CleanupEvent for pumpkin::plugin::event::$ext_record {
                    fn cleanup_event(&self, _state: &mut PluginHostState) {
                        $(self.$ext_field.cleanup_event(_state);)*
                    }
                }
            )*
        )*

        pub(crate) fn event_type_to_name(event_type: EventType) -> &'static str {
            match event_type {
                $(EventType::$variant => <$payload>::get_name_static(),)*
            }
        }

        impl pumpkin::plugin::event::HostEvent for PluginHostState {
            fn drop(&mut self, rep: Resource<WasmEvent>) -> wasmtime::Result<()> {
                self.drop(rep)
            }

            $(
                impl_event_getter_setter!($payload, $getter, $setter);
                $(impl_event_getter_setter!($payload, $ext_getter, $ext_setter, $ext_record);)*
            )*
        }
    };
}

include!(concat!(env!("OUT_DIR"), "/event_bindings.rs"));

pub struct WasmPluginEventHandler {
    pub handler_id: u32,
    pub priority: EventPriority,
    pub blocking: bool,
    pub plugin: Arc<WasmPlugin>,
    pub source: String,
}

/// Fields added to a published event, read and written through their own record.
pub trait EventExtension<W> {
    const WRITABLE: bool;

    fn to_wasm_extension(&self, state: &mut PluginHostState) -> wasmtime::Result<W>;

    fn apply_wasm_extension(
        &mut self,
        data: W,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()>;
}

pub trait ToFromWasmEvent {
    type Wit: CleanupEvent;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> wasmtime::Result<Self::Wit>;

    // Some events can only update a live payload, e.g. those with entity references.
    fn from_wasm_event(event: Self::Wit, state: &mut PluginHostState) -> wasmtime::Result<Self>
    where
        Self: Sized,
    {
        event.cleanup_event(state);
        Err(wasmtime::Error::msg("event requires an existing payload"))
    }

    fn apply_wasm_event(
        &mut self,
        event: Self::Wit,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()>
    where
        Self: Sized,
    {
        *self = Self::from_wasm_event(event, state)?;
        Ok(())
    }
}

pub(super) fn to_wasm_block_name(block: &'static Block) -> String {
    format!("minecraft:{}", block.name)
}

pub(super) fn from_wasm_block_name(block_name: &str) -> &'static Block {
    Block::from_registry_key(block_name.strip_prefix("minecraft:").unwrap_or(block_name))
        .unwrap_or(&Block::AIR)
}

pub(super) fn to_wasm_entity_type(entity_type: &'static EntityType) -> String {
    format!("minecraft:{}", entity_type.resource_name)
}

pub(super) fn from_wasm_entity_type(entity_type: &str) -> &'static EntityType {
    EntityType::from_name(
        entity_type
            .strip_prefix("minecraft:")
            .unwrap_or(entity_type),
    )
    .unwrap_or(&EntityType::PLAYER)
}

impl From<ClickType> for pumpkin::plugin::common::ClickType {
    fn from(click_type: ClickType) -> Self {
        match click_type {
            ClickType::Left => Self::Left,
            ClickType::Right => Self::Right,
            ClickType::ShiftLeft => Self::ShiftLeft,
            ClickType::ShiftRight => Self::ShiftRight,
            ClickType::Middle => Self::Middle,
            ClickType::Drop => Self::Drop,
            ClickType::ControlDrop => Self::ControlDrop,
            ClickType::DoubleClick => Self::DoubleClick,
            ClickType::NumberKey(_) => Self::NumberKey,
            ClickType::Unknown => Self::Unknown,
        }
    }
}

// The WIT case drops the hotbar slot, so a written-back number key uses slot 0.
impl From<pumpkin::plugin::common::ClickType> for ClickType {
    fn from(click_type: pumpkin::plugin::common::ClickType) -> Self {
        use pumpkin::plugin::common::ClickType as Wit;
        match click_type {
            Wit::Left => Self::Left,
            Wit::Right => Self::Right,
            Wit::ShiftLeft => Self::ShiftLeft,
            Wit::ShiftRight => Self::ShiftRight,
            Wit::Middle => Self::Middle,
            Wit::Drop => Self::Drop,
            Wit::ControlDrop => Self::ControlDrop,
            Wit::DoubleClick => Self::DoubleClick,
            Wit::NumberKey => Self::NumberKey(0),
            Wit::Unknown => Self::Unknown,
        }
    }
}

impl DynEventHandler for WasmPluginEventHandler {
    fn handle_dyn<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: QueuedEvent,
    ) -> BoxFuture<'a, Result<(), HandlerFailed>> {
        Box::pin(async move {
            let server = Arc::clone(server);
            let handler_id = self.handler_id;
            let plugin = Arc::clone(&self.plugin);
            let packet_writer = pumpkin_core::net::bedrock::current_packet_writer();
            let in_chat = pumpkin_core::net::chat::in_chat_callback();
            let result = self
                .plugin
                .store
                .call_guest_with_context(packet_writer, in_chat, move |mut guest| {
                    Box::pin(async move {
                        let owned =
                            guest.with(|mut store| store.data_mut().add::<WasmEvent>(Some(event)))?;
                        let server_resource = guest.with(|mut store| store.data_mut().add(server));
                        let result = match server_resource {
                            Ok(server) => {
                                let borrow = Resource::new_borrow(owned.rep());
                                plugin
                                    .instance::<crate::Plugin>()
                                    .call_handle_event(&mut guest, handler_id, server, borrow)
                                    .await
                            }
                            Err(error) => Err(error),
                        };
                        let cleanup = guest.with(|mut store| store.data_mut().drop(owned));
                        if let Err(error) = &cleanup {
                            tracing::error!(handler_id, %error, "Failed to remove Wasm event resource");
                        }
                        result.and(cleanup)
                    })
                })
                .await;
            result.map_err(|error| {
                tracing::error!(handler_id, %error, "Wasm event dispatch failed");
                HandlerFailed
            })
        })
    }

    fn get_priority(&self) -> &pumpkin_core::plugin::EventPriority {
        &self.priority
    }

    fn is_blocking(&self) -> bool {
        self.blocking
    }

    fn source(&self) -> Option<&str> {
        Some(&self.source)
    }
}

#[cfg(test)]
mod tests {
    use super::{CleanupEvent, PluginHostState, ToFromWasmEvent};
    use crate::pumpkin::plugin::event::{LoginDecision as WitLoginDecision, LoginIdentity};
    use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
    use pumpkin_core::plugin::{
        block::block_drop_item::BlockDropItemEvent,
        events::player::{LoginDecision, LoginQueryAnswer, PlayerAuthenticationFailedEvent},
        server::server_broadcast::ServerBroadcastEvent,
        vehicle::vehicle_move::VehicleMoveEvent,
    };
    use pumpkin_core::{data::VanillaData, server::Server};
    use pumpkin_data::{dimension::Dimension, item::Item, item_stack::ItemStack};
    use pumpkin_util::{
        math::{position::BlockPos, vector3::Vector3},
        text::TextComponent,
    };
    use std::sync::Arc;

    #[test]
    fn failed_broadcast_allocation_releases_the_first_handle() {
        let mut state = PluginHostState::new();
        state.resource_table.set_max_capacity(1);
        let event =
            ServerBroadcastEvent::new(TextComponent::text("hello"), TextComponent::text("server"));
        assert!(event.to_wasm_event(&mut state).is_err());
        assert!(state.resource_table.is_empty());
    }

    #[test]
    fn stale_list_entry_does_not_leak_later_handles() -> wasmtime::Result<()> {
        use crate::pumpkin::plugin::text::TextComponent as TextResource;
        let mut state = PluginHostState::new();
        let handles =
            super::map_event_resources(&mut state, ["a", "b", "c"].into_iter(), |state, text| {
                state.add::<TextResource>(TextComponent::text(text))
            })?;
        handles[1].cleanup_event(&mut state);
        assert!(
            super::consume_event_resources(&mut state, handles, super::take_event_resource)
                .is_err()
        );
        assert!(state.resource_table.is_empty());
        Ok(())
    }

    #[test]
    fn stale_handle_rejects_replacement_and_consumes_remaining_handles() -> wasmtime::Result<()> {
        let mut state = PluginHostState::new();
        let mut event =
            ServerBroadcastEvent::new(TextComponent::text("hello"), TextComponent::text("server"));
        let data = event.to_wasm_event(&mut state)?;
        data.message.cleanup_event(&mut state);
        let slot = state.add::<super::WasmEvent>(None)?;
        assert!(event.apply_wasm_event(data, &mut state).is_err());
        state.drop(slot)?;
        assert_eq!(event.message, TextComponent::text("hello"));
        assert_eq!(event.sender, TextComponent::text("server"));
        assert!(state.resource_table.is_empty());
        Ok(())
    }

    #[test]
    fn replacement_consumes_returned_handles_in_guest_order() -> wasmtime::Result<()> {
        let mut state = PluginHostState::new();
        let mut event =
            ServerBroadcastEvent::new(TextComponent::text("hello"), TextComponent::text("server"));
        let mut data = event.to_wasm_event(&mut state)?;
        assert_eq!(state.get(&data.message)?, &event.message);
        assert_eq!(state.get(&data.sender)?, &event.sender);
        std::mem::swap(&mut data.message, &mut data.sender);
        event.apply_wasm_event(data, &mut state)?;
        assert_eq!(event.message, TextComponent::text("server"));
        assert_eq!(event.sender, TextComponent::text("hello"));
        assert!(state.resource_table.is_empty());
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn block_drop_writeback_applies_the_flag_even_if_items_cannot_be_read()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::pumpkin::plugin::item_stack::ItemStack as ItemStackResource;

        let folder = tempfile::tempdir()?;
        let basic = BasicConfiguration {
            default_level_name: folder.path().to_string_lossy().into_owned(),
            allow_nether: false,
            allow_end: false,
            allow_chat_reports: false,
            ..Default::default()
        };
        let mut advanced = AdvancedConfiguration::default();
        advanced.update_checker.enabled = false;
        advanced.networking.java.online_mode = false;
        advanced.networking.bedrock.enabled = false;
        let server = Server::new(
            basic,
            advanced,
            TelemetryConfig::default(),
            VanillaData::default(),
            Vec::new(),
        )
        .await?;

        let mut state = PluginHostState::new();
        let mut event = BlockDropItemEvent::new(
            BlockPos::new(0, 64, 0),
            server.get_world_from_dimension(&Dimension::OVERWORLD),
            None,
            vec![ItemStack::new(1, &Item::STONE)],
        );

        let mut data = event.to_wasm_event(&mut state)?;
        data.items.cleanup_event(&mut state);
        data.items = vec![
            state.add::<ItemStackResource>(Arc::new(tokio::sync::Mutex::new(ItemStack::new(
                3,
                &Item::DIAMOND,
            ))))?,
        ];
        event.apply_wasm_event(data, &mut state)?;
        assert_eq!(event.items[0].item.id, Item::DIAMOND.id);
        assert_eq!(event.items[0].item_count, 3);

        for cancelled in [true, false] {
            event.cancelled = !cancelled;
            let mut data = event.to_wasm_event(&mut state)?;
            data.items[0].cleanup_event(&mut state);
            data.cancelled = cancelled;
            // Takes the freed slot, so the stale item handle has the wrong type.
            let filler = state.add::<super::WasmEvent>(None)?;
            assert!(event.apply_wasm_event(data, &mut state).is_err());
            state.drop(filler)?;
            assert_eq!(event.cancelled, cancelled);
            assert_eq!(event.items[0].item.id, Item::DIAMOND.id);
        }
        assert!(state.resource_table.is_empty());
        Ok(())
    }

    #[test]
    fn login_writeback_only_changes_the_decision() -> wasmtime::Result<()> {
        let mut state = PluginHostState::new();
        let mut event = PlayerAuthenticationFailedEvent {
            connection_id: 7,
            player_name: "Alice".into(),
            player_uuid: uuid::Uuid::from_u128(1),
            ip_address: ([127, 0, 0, 1], 25565).into(),
            server_hash: "hash".into(),
            answer: Some(LoginQueryAnswer {
                channel: "test:auth".into(),
                data: Some(vec![1, 2].into()),
            }),
            decision: LoginDecision::Deny,
            kick_message: TextComponent::text("denied"),
        };
        let mut data = event.to_wasm_event(&mut state)?;
        assert_eq!(data.answer.take().unwrap().data, Some(vec![1, 2]));
        data.player_name = "Mallory".into();
        data.decision = WitLoginDecision::Accept(LoginIdentity {
            id: uuid::Uuid::from_u128(2).into(),
            name: "Bob".into(),
        });
        event.apply_wasm_event(data, &mut state)?;
        assert_eq!(event.player_name, "Alice");
        assert!(event.answer.is_some());
        assert_eq!(
            event.decision,
            LoginDecision::Accept {
                uuid: uuid::Uuid::from_u128(2),
                name: "Bob".into(),
            }
        );
        assert!(state.resource_table.is_empty());
        Ok(())
    }

    #[test]
    fn selective_writeback_maps_positions_and_preserves_vehicle_id() -> wasmtime::Result<()> {
        let mut state = PluginHostState::new();
        let mut event =
            VehicleMoveEvent::new(7, Vector3::new(1., 2., 3.), Vector3::new(4., 5., 6.));
        let mut data = event.to_wasm_event(&mut state)?;
        assert_eq!(data.from_position, (1., 2., 3.));
        data.vehicle_id = 8;
        data.to_position = (9., 10., 11.);
        data.cancelled = true;
        event.apply_wasm_event(data, &mut state)?;
        assert_eq!(event.vehicle_id, 7);
        assert_eq!(event.to, Vector3::new(9., 10., 11.));
        assert!(event.cancelled);
        Ok(())
    }
}
