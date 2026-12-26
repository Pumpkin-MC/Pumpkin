use crate::{
    events::{WasmPluginEventHandler, event_type_to_name},
    plugin::WasmPlugin,
    pumpkin::plugin::{
        context::Context,
        event::{EventPriority as WitEventPriority, EventType},
    },
    state::PluginHostState,
};
use pumpkin_core::plugin::{DynEventHandler, EventPriority};
use pumpkin_plugin_host::context::{EventSource, PluginContext};
use std::sync::{Arc, Weak};
use wasmtime::component::Resource;

impl EventSource for WasmPlugin {
    fn handler(
        self: Arc<Self>,
        handler_id: u32,
        priority: EventPriority,
        blocking: bool,
        source: String,
    ) -> Arc<dyn DynEventHandler> {
        Arc::new(WasmPluginEventHandler {
            handler_id,
            priority,
            blocking,
            plugin: self,
            source,
        })
    }
}

impl From<EventType> for &'static str {
    fn from(event: EventType) -> Self {
        event_type_to_name(event)
    }
}

impl From<WitEventPriority> for EventPriority {
    fn from(priority: WitEventPriority) -> Self {
        match priority {
            WitEventPriority::Highest => Self::Highest,
            WitEventPriority::High => Self::High,
            WitEventPriority::Normal => Self::Normal,
            WitEventPriority::Low => Self::Low,
            WitEventPriority::Lowest => Self::Lowest,
        }
    }
}

impl PluginHostState {
    pub(crate) fn add_context(
        &mut self,
        core: Arc<pumpkin_core::plugin::Context>,
    ) -> wasmtime::Result<Resource<Context>> {
        self.add(Arc::new(PluginContext {
            core,
            events: self
                .plugin
                .clone()
                .map(|plugin| plugin as Weak<dyn EventSource>),
            data_folder: self
                .native_data_folder
                .clone()
                .unwrap_or_else(|| "data".into()),
            marketplace: self.marketplace_metadata.clone(),
        }))
    }
}
