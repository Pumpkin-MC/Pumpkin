//! Chat delivery shared by the native and Wasm hosts.
use crate::{HostContext, HostResult};
use pumpkin_macros::api;

pub const API_SINCE: &str = "0.3.0";

#[api(import = "player")]
pub type Player = crate::server::Player;
#[api(import = "text")]
pub type TextComponent = crate::server::TextComponent;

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
    let server = ctx.require_server()?;
    let mut audience = server.online_audience(players);
    if let Some(node) = permission {
        audience.retain(|player| player.has_permission(server, &node));
    }
    for player in audience {
        player.send_system_message(&message);
    }
    if console {
        tracing::info!("{}", message.to_pretty_console());
    }
    Ok(())
}
