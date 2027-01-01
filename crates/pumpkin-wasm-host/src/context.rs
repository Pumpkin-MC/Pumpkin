use crate::{
    events::{WasmPluginEventHandler, event_type_from_case, event_type_to_name},
    plugin::WasmPlugin,
    pumpkin::plugin::{
        context::{Context, HostContext},
        event::{EventPriority as WitEventPriority, EventType},
    },
    state::PluginHostState,
};
use pumpkin_core::plugin::{DynEventHandler, EventPriority};
use pumpkin_plugin_host::context::{EventSource, PluginContext};
use std::sync::{Arc, Weak};
use wasmtime::component::{Linker, Resource, Val};

const CONTEXT_INTERFACE: &str = "pumpkin:plugin/context@0.2.1";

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

/// Replaces the generated `register-event`: Wasmtime links only equal enums, so plugins built
/// before an event was added would not load. This one goes by the event's name.
pub(crate) fn link_register_event(linker: &mut Linker<PluginHostState>) -> wasmtime::Result<()> {
    linker.allow_shadowing(true);
    linker.instance(CONTEXT_INTERFACE)?.func_new(
        "[method]context.register-event",
        |mut store, _, params, _| {
            let [
                Val::Resource(context),
                Val::U32(handler_id),
                Val::Enum(event),
                Val::Enum(priority),
                Val::Bool(blocking),
            ] = params
            else {
                wasmtime::bail!("unexpected `register-event` parameters");
            };
            let context = context.try_into_resource::<Context>(&mut store)?;
            let Some(event) = event_type_from_case(event) else {
                wasmtime::bail!("this server has no `{event}` event");
            };
            let priority = match priority.as_str() {
                "highest" => WitEventPriority::Highest,
                "high" => WitEventPriority::High,
                "normal" => WitEventPriority::Normal,
                "low" => WitEventPriority::Low,
                "lowest" => WitEventPriority::Lowest,
                other => wasmtime::bail!("unknown event priority `{other}`"),
            };
            store
                .data_mut()
                .register_event(context, *handler_id, event, priority, *blocking)
        },
    )?;
    linker.allow_shadowing(false);
    Ok(())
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
