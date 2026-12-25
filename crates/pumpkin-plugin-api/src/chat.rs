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

pub use crate::host::chat::send_to_audience;

use crate::{
    Context, EventHandler, EventKind, EventRef, Player, Server, TextComponent, World,
    events::{EventPriority, PlayerChatRenderEvent, PlayerChatViewerEvent},
};

/// A selection of players and optionally the server console.
#[must_use]
pub struct Audience<'a> {
    server: &'a Server,
    players: Option<Vec<Player>>,
    permission: Option<String>,
    console: bool,
}

impl Server {
    /// Selects all online players at send time.
    pub const fn audience(&self) -> Audience<'_> {
        Audience {
            server: self,
            players: None,
            permission: None,
            console: false,
        }
    }
}

impl Audience<'_> {
    /// Replaces the selection. An empty list sends to no players.
    pub fn players(mut self, players: impl IntoIterator<Item = Player>) -> Self {
        self.players = Some(players.into_iter().collect());
        self
    }

    /// Selects the players currently in this world.
    pub fn world(self, world: World) -> Self {
        let players = self.server.get_players_in_world(world);
        self.players(players)
    }

    /// Restricts the player selection to holders of a permission.
    pub fn permission(mut self, node: impl Into<String>) -> Self {
        self.permission = Some(node.into());
        self
    }

    /// Includes the console. Use `players([]).with_console()` for console only.
    pub const fn with_console(mut self) -> Self {
        self.console = true;
        self
    }

    /// Sends a system message using the recipient's edition and locale.
    pub async fn send(self, message: TextComponent) {
        send_to_audience(message, self.players, self.permission, self.console).await;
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
        self.register_event_handler(handler, priority, true)
    }

    /// Registers a renderer that runs separately for each recipient.
    pub fn register_viewer_renderer(
        &self,
        handler: impl EventHandler<PlayerChatViewerEvent>,
        priority: EventPriority,
    ) -> u32 {
        self.register_event_handler(handler, priority, true)
    }
}
