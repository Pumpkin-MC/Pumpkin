use crate::{HostContext, HostResult};
use pumpkin_macros::api;

pub const API_SINCE: &str = "0.1.0";

#[api]
pub type PluginId = String;

#[api]
pub type IpcMessage = Vec<u8>;

/// Sends a message to another plugin and returns its response.
///
/// The message is transferred by value. The call may suspend while the
/// recipient runs or waits on host work.
#[api]
pub async fn send_ipc_message(
    ctx: &HostContext<'_>,
    recipient: PluginId,
    message: IpcMessage,
) -> HostResult<Result<Result<IpcMessage, String>, ()>> {
    let server = ctx.require_server()?;
    let sender = ctx.name.ok_or("Plugin name not available")?;
    Ok(server
        .plugin_manager
        .send_message(sender, &recipient, &message)
        .await)
}
