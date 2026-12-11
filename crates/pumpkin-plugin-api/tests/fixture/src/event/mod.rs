use pumpkin_plugin_api::Context;

#[cfg(feature = "production-host")]
pub(crate) struct Recorder;

#[cfg(feature = "production-host")]
macro_rules! world_event {
    ($kind:ident, $data:ident, $mode:ident, $fields:expr, $edit:block) => {
        impl pumpkin_plugin_api::events::EventHandler<$kind> for $crate::event::Recorder {
            async fn handle(&self, _server: pumpkin_plugin_api::Server, event: pumpkin_plugin_api::events::EventRef<'_, $kind>) {
                let mut $data = event.get().expect("fixture could not read event");
                let $mode = $crate::support::protocol::handler_mode(stringify!($kind));
                let mut observed = $fields;
                observed["kind"] = json!(stringify!($kind));
                observed["world"] = json!($data.target_world.get_name());
                $crate::support::protocol::OBSERVATIONS.lock().unwrap().push(observed);
                $data.cancelled = $mode == "cancel";
                $edit
                event.set($data).expect("fixture could not update event");
            }
        }
    };
}

#[cfg(feature = "production-host")]
macro_rules! register_events {
    ($context:expr; $($kind:ty),* $(,)?) => { $(
        $context.register_event_handler::<$kind, _>($crate::event::Recorder, pumpkin_plugin_api::EventPriority::Normal, true);
    )* };
}

#[cfg(feature = "production-host")]
pub mod block;
#[cfg(feature = "production-host")]
pub mod entity;
#[cfg(feature = "production-host")]
pub mod hanging;
#[cfg(feature = "production-host")]
pub mod inventory;
pub mod player;

pub(crate) fn register(context: &Context) {
    #[cfg(feature = "production-host")]
    block::register(context);
    #[cfg(feature = "production-host")]
    entity::register(context);
    #[cfg(feature = "production-host")]
    hanging::register(context);
    #[cfg(feature = "production-host")]
    inventory::register(context);
    player::register(context);
}
