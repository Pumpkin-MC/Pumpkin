use std::time::Duration;

use pumpkin::plugin::Plugin;
use pumpkin_api_macros::{plugin_impl, plugin_method};

#[plugin_method]
async fn on_ipc_message(&self, _sender: &str, _message: &[u8]) -> Result<Vec<u8>, String> {
    tokio::time::sleep(Duration::from_millis(1)).await;
    Ok(b"pong".to_vec())
}

#[plugin_impl]
struct TimerPlugin;

impl TimerPlugin {
    const fn new() -> Self {
        Self
    }
}

/// The server polls plugin futures on its own runtime, which is not the plugin's Tokio.
/// A runtime without a timer driver stands in for it: the method must use the plugin's runtime.
#[test]
fn plugin_method_is_polled_inside_the_plugin_runtime() -> Result<(), Box<dyn std::error::Error>> {
    let server_runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let reply = server_runtime.block_on(TimerPlugin::new().on_ipc_message("server", b"ping"))?;
    assert_eq!(reply, b"pong");
    Ok(())
}
