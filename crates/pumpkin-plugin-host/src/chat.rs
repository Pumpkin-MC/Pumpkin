//! Chat delivery shared by the native and Wasm hosts.
use crate::{HostContext, HostResult};
use pumpkin_core::plugin::{
    Payload,
    player::{PlayerChatRenderEvent, PlayerChatViewerEvent},
};
use pumpkin_macros::api;
use std::sync::{Arc, Weak};

pub const API_SINCE: &str = "0.3.0";

#[api(import = "player")]
pub type Player = crate::server::Player;
#[api(import = "world")]
pub type World = crate::server::World;
#[api(import = "text")]
pub type TextComponent = crate::server::TextComponent;
#[api(import = "context")]
pub type Context = Arc<crate::context::PluginContext>;
#[api(import = "event")]
pub type EventPriority = crate::context::EventPriority;

/// Selects which event the host passes to the plugin's handle-event callback.
#[api]
#[derive(Clone, Copy)]
pub enum ChatRenderer {
    /// Edit player-chat-render once before delivery.
    Shared,
    /// Edit player-chat-viewer separately for each recipient.
    PerViewer,
}

/// Registers a blocking renderer using a plugin event handler ID.
/// Cancelling a per-viewer render suppresses only that viewer's copy.
#[api]
pub fn register_renderer(
    context: &Context,
    handler_id: u32,
    renderer: ChatRenderer,
    priority: EventPriority,
) -> HostResult<()> {
    let event = match renderer {
        ChatRenderer::Shared => PlayerChatRenderEvent::get_name_static(),
        ChatRenderer::PerViewer => PlayerChatViewerEvent::get_name_static(),
    };
    <&crate::context::Context>::from(context).register_event(handler_id, event, priority, true)
}

#[derive(Clone, Default)]
enum Selection {
    #[default]
    All,
    World(Weak<pumpkin_core::world::World>),
    Players(Arc<[Weak<pumpkin_core::entity::player::Player>]>),
}

/// Reusable selection resolved at delivery time. It never keeps players or worlds alive.
#[derive(Clone, Default)]
pub struct AudienceState {
    selection: Selection,
    permission: Option<String>,
    console: bool,
}

#[repr(transparent)]
#[derive(ref_cast::RefCast, Default)]
pub struct Audience(pub AudienceState);

impl<'a> From<&'a mut AudienceState> for &'a mut Audience {
    fn from(state: &'a mut AudienceState) -> Self {
        ref_cast::RefCast::ref_cast_mut(state)
    }
}

#[api(resource, mapped)]
impl Audience {
    /// Starts with all online players and no console output.
    #[api(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Selects all online players again, preserving filters.
    pub fn all(&mut self) {
        self.0.selection = Selection::All;
    }

    /// Replaces the selection with specific sessions. An empty list selects nobody.
    pub fn players(&mut self, players: Vec<Player>) {
        self.0.selection = Selection::Players(
            players
                .into_iter()
                .map(|player| Arc::downgrade(&player))
                .collect(),
        );
    }

    /// Selects players in this world at send time.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The guest transfers its world handle. The audience keeps only a weak reference."
    )]
    pub fn world(&mut self, world: World) {
        self.0.selection = Selection::World(Arc::downgrade(&world));
    }

    /// Restricts players to holders of a permission. Pass none to clear the filter.
    pub fn permission(&mut self, node: Option<String>) {
        self.0.permission = node;
    }

    /// Toggles console output independently of the player selection.
    pub const fn include_console(&mut self, enabled: bool) {
        self.0.console = enabled;
    }

    /// Returns the current filtered recipients for use in chat events.
    #[api(blocking)]
    pub fn recipients(&self, ctx: &HostContext<'_>) -> HostResult<Vec<Player>> {
        let server = ctx.require_server()?;
        let mut players = match &self.0.selection {
            Selection::All => server.online_audience(None),
            Selection::Players(selected) => {
                server.online_audience(Some(selected.iter().filter_map(Weak::upgrade).collect()))
            }
            Selection::World(world) => {
                let Some(world) = world.upgrade() else {
                    return Ok(Vec::new());
                };
                server.online_audience(Some(world.players.load().to_vec()))
            }
        };
        if let Some(node) = &self.0.permission {
            players.retain(|player| player.has_permission(server, node));
        }
        Ok(players)
    }

    /// Sends a system message in each recipient's edition and locale.
    #[api(blocking)]
    pub fn send(&self, ctx: &HostContext<'_>, message: TextComponent) -> HostResult<()> {
        let players = self.recipients(ctx)?;
        for player in players {
            player.send_system_message(&message);
        }
        if self.0.console {
            tracing::info!("{}", message.to_pretty_console());
        }
        Ok(())
    }
}

/// Sends a system message once per selected online session.
/// Omit players to select everyone. An empty list selects nobody.
/// The permission filter applies to players only. Console output is opt-in.
#[api(blocking)]
pub fn send_to_audience(
    ctx: &HostContext<'_>,
    message: TextComponent,
    players: Option<Vec<Player>>,
    permission: Option<String>,
    console: bool,
) -> HostResult<()> {
    let mut audience = Audience::new();
    if let Some(players) = players {
        audience.players(players);
    }
    audience.permission(permission);
    audience.include_console(console);
    audience.send(ctx, message)
}
