#[cfg(feature = "production-host")]
pub mod handlers {
    use crate::event::Recorder;
    use crate::support::protocol::{OBSERVATIONS, face_name, hand_name, handler_mode, position};
    use pumpkin_plugin_api::Context;
    use pumpkin_plugin_api::events::{
        PlayerBucketEmptyEvent, PlayerBucketFillEvent, PlayerInteractEvent,
        PlayerTakeLecternBookEvent,
    };
    use pumpkin_plugin_api::{
        Server,
        events::{EventHandler, EventRef},
    };
    use serde_json::json;

    world_event!(
        PlayerBucketEmptyEvent,
        data,
        mode,
        json!({"pos": position(&data.block_pos), "bucket": data.bucket}),
        {}
    );

    world_event!(
        PlayerBucketFillEvent,
        data,
        mode,
        json!({"pos": position(&data.block_pos), "bucket": data.bucket}),
        {}
    );

    impl EventHandler<PlayerInteractEvent> for Recorder {
        async fn handle(&self, _server: Server, event: EventRef<'_, PlayerInteractEvent>) {
            let mut data = event.get().expect("interaction event");
            OBSERVATIONS.lock().unwrap().push(json!({
            "kind": "PlayerInteractEvent", "hand": hand_name(data.hand),
            "face": data.clicked_face.map(face_name), "pos": data.clicked_pos.as_ref().map(position),
        }));
            data.cancelled = handler_mode("PlayerInteractEvent") == "cancel";
            event.set(data).expect("interaction event update");
        }
    }

    impl EventHandler<PlayerTakeLecternBookEvent> for Recorder {
        async fn handle(&self, _server: Server, event: EventRef<'_, PlayerTakeLecternBookEvent>) {
            let mut data = event.get().expect("lectern event");
            OBSERVATIONS.lock().unwrap().push(json!({
                "kind": "PlayerTakeLecternBookEvent", "pos": position(&data.block_pos),
            }));
            if handler_mode("PlayerTakeLecternBookEvent") == "close" {
                data.player.close_inventory().await;
            }
            data.cancelled = handler_mode("PlayerTakeLecternBookEvent") == "cancel";
            event.set(data).expect("lectern event update");
        }
    }
    pub(crate) fn register(context: &Context) {
        register_events!(context; PlayerBucketEmptyEvent, PlayerBucketFillEvent, PlayerInteractEvent, PlayerTakeLecternBookEvent);
    }
}
#[cfg(feature = "production-host")]
pub(crate) use handlers::register;

#[cfg(feature = "controlled-host")]
pub mod chat {
    use pumpkin_plugin_api::{
        Context, EventPriority, Server,
        events::{EventHandler, EventRef, PlayerChatEvent},
    };
    struct ChatGuard;

    impl EventHandler<PlayerChatEvent> for ChatGuard {
        async fn handle(&self, _server: Server, event: EventRef<'_, PlayerChatEvent>) {
            let Ok(mut chat) = event.get() else {
                return;
            };
            // Exercise an async permission check from inside an event handler.
            if !chat.player.has_permission("fixture.chat".to_string()).await {
                chat.cancelled = true;
                let _ = event.set(chat);
            }
        }
    }

    pub(crate) fn register(context: &Context) {
        context.register_event_handler::<PlayerChatEvent, _>(
            ChatGuard,
            EventPriority::Normal,
            true,
        );
    }
}
#[cfg(feature = "controlled-host")]
pub(crate) use chat::register;
