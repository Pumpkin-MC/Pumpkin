//! Player chat and targeted system messages.
//!
//! Blocking handlers run in order. Use [`PlayerChatEvent`] for plain text moderation,
//! [`AsyncPlayerChatEvent`] for legacy formatting, then [`PlayerChatRenderEvent`] for
//! components shared by all viewers. [`PlayerChatViewerEvent`] is dispatched only when
//! registered, once per selected player. Cancelling it hides the message from that viewer.
//! Changing the rendering never replaces the original signed Java message.
//!
//! [`PlayerChatEvent`]: crate::events::PlayerChatEvent
//! [`AsyncPlayerChatEvent`]: crate::events::AsyncPlayerChatEvent

use crate::host::chat::{self, ChatRenderer as RenderMode};
pub use crate::host::{chat::send_to_audience, player::ChatError};

use crate::{
    Context, EventHandler, EventKind, EventRef, Player, Server, TextComponent, World,
    events::{EventPriority, PlayerChatRenderEvent, PlayerChatViewerEvent, store_handler},
};

/// A selection of players and optionally the server console.
#[must_use]
pub struct Audience(chat::Audience);

impl Server {
    /// Selects all online players at send time.
    pub fn audience(&self) -> Audience {
        Audience(chat::Audience::new())
    }
}

impl Audience {
    /// Selects all online players again, preserving filters.
    pub fn all(self) -> Self {
        self.0.all();
        self
    }

    /// Replaces the selection. An empty list sends to no players.
    pub fn players(self, players: impl IntoIterator<Item = Player>) -> Self {
        self.0.players(players.into_iter().collect());
        self
    }

    /// Selects the players in this world at delivery time.
    pub fn world(self, world: World) -> Self {
        self.0.world(world);
        self
    }

    /// Restricts the player selection to holders of a permission.
    pub fn permission(self, node: impl AsRef<str>) -> Self {
        self.0.permission(Some(node.as_ref()));
        self
    }

    /// Removes any permission filter from this audience.
    pub fn clear_permission(self) -> Self {
        self.0.permission(None);
        self
    }

    /// Includes the console. Use `players([]).with_console()` for console only.
    pub fn with_console(self) -> Self {
        self.console(true)
    }

    /// Toggles console output independently of the player selection.
    pub fn console(self, enabled: bool) -> Self {
        self.0.include_console(enabled);
        self
    }

    /// The underlying host resource, for mutating an audience in place.
    #[must_use]
    pub const fn raw(&self) -> &chat::Audience {
        &self.0
    }

    /// Resolves current recipients for a chat event.
    pub async fn recipients(&self) -> Vec<Player> {
        self.0.recipients().await
    }

    /// Sends a system message using the recipient's edition and locale.
    pub async fn send(&self, message: TextComponent) {
        self.0.send(message).await;
    }
}

/// Adapts a synchronous component transformation to a blocking chat handler.
/// Implement [`EventHandler`] directly when rendering needs to await a host call.
///
/// ```no_run
/// use pumpkin_plugin_api::{Context, TextComponent, chat::ChatRenderer,
///     events::{EventPriority, PlayerChatRenderEvent}};
///
/// fn register(ctx: &Context) {
///     ctx.register_chat_renderer(ChatRenderer(|chat: &mut PlayerChatRenderEvent| {
///         chat.rendered = TextComponent::text("[Global] ").add_child(chat.rendered.copy());
///     }), EventPriority::Normal);
/// }
/// ```
pub struct ChatRenderer<F>(pub F);

impl<E: EventKind, F: Fn(&mut E) + Send + Sync + 'static> EventHandler<E> for ChatRenderer<F> {
    async fn handle(&self, _server: Server, event: EventRef<'_, E>) {
        if let Err(error) = event.update(&self.0) {
            tracing::warn!("Cannot update chat rendering: {error}");
        }
    }
}

impl Context {
    /// Registers a renderer that runs once for each message.
    pub fn register_chat_renderer(
        &self,
        handler: impl EventHandler<PlayerChatRenderEvent>,
        priority: EventPriority,
    ) -> u32 {
        let id = store_handler(handler);
        chat::register_renderer(self, id, RenderMode::Shared, priority);
        id
    }

    /// Registers a renderer that runs separately for each recipient.
    pub fn register_viewer_renderer(
        &self,
        handler: impl EventHandler<PlayerChatViewerEvent>,
        priority: EventPriority,
    ) -> u32 {
        let id = store_handler(handler);
        chat::register_renderer(self, id, RenderMode::PerViewer, priority);
        id
    }
}
