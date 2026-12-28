use crate::{HostResult, permission::Permission};
use pumpkin_core::{command::argument_builder::ArgumentBuilder, plugin::DynEventHandler};
use pumpkin_macros::api;
use ref_cast::RefCast;
use std::sync::{Arc, Weak};

pub const API_SINCE: &str = "0.1.0";

#[api(import = "server")]
pub type Server = Arc<pumpkin_core::server::Server>;
#[api(import = "event")]
pub type EventType = &'static str;
#[api(import = "event")]
pub type EventPriority = pumpkin_core::plugin::api::events::EventPriority;
#[api(import = "command")]
pub type Command = crate::command::Command;
#[api(import = "player")]
pub type JavaMinecraftVersion = pumpkin_util::version::JavaMinecraftVersion;

/// Verified marketplace metadata for signed plugins.
#[api]
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct MarketplaceMetadata {
    /// The marketplace base URL where this plugin is registered.
    pub marketplace_url: String,
    /// The unique plugin ID on the marketplace.
    pub plugin_id: i64,
    /// The canonical plugin name.
    pub plugin_name: String,
    /// The semver version string of the plugin.
    pub version: String,
    /// Developer ID.
    pub dev_id: i64,
    /// Developer display name or username.
    pub dev_name: String,
    /// Whether this is a paid marketplace plugin.
    pub is_paid: bool,
    /// The buyer / licensee user ID (0 for free/open-source).
    pub user_id: i64,
    /// Unique license key issued to the buyer, if paid.
    pub license_key: Option<String>,
    /// ISO-8601 timestamp of when this binary/license was issued.
    pub issued_at: String,
}

/// Creates a handler that calls back into the plugin which owns this context.
pub trait EventSource: Send + Sync {
    fn handler(
        self: Arc<Self>,
        id: u32,
        priority: EventPriority,
        blocking: bool,
        source: String,
    ) -> Arc<dyn DynEventHandler>;
}

pub struct PluginContext {
    pub core: Arc<pumpkin_core::plugin::Context>,
    pub events: Option<Weak<dyn EventSource>>,
    pub data_folder: String,
    pub marketplace: Option<MarketplaceMetadata>,
}

/// A contextual handle for plugin-related operations.
#[repr(transparent)]
#[derive(RefCast)]
pub struct Context(pub Arc<PluginContext>);

impl<'a> From<&'a Arc<PluginContext>> for &'a Context {
    fn from(context: &'a Arc<PluginContext>) -> Self {
        Context::ref_cast(context)
    }
}

#[api(resource, mapped)]
impl Context {
    /// Registers a handler for a specific event.
    ///
    /// * `handler-id`: Unique ID for the event handler.
    /// * `event-type`: The type of event to listen for.
    /// * `event-priority`: When this handler should be called relative to others.
    /// * `blocking`: If true, the returned event updates the event being
    ///   dispatched. Otherwise the result is ignored. Either kind of
    ///   handler may suspend
    pub fn register_event(
        &self,
        handler_id: u32,
        event_type: EventType,
        event_priority: EventPriority,
        blocking: bool,
    ) -> HostResult<()> {
        let plugin = self
            .0
            .events
            .as_ref()
            .ok_or("Plugin state uninitialized")?
            .upgrade()
            .ok_or("Plugin has been dropped")?;
        let handler = plugin.handler(
            handler_id,
            event_priority,
            blocking,
            self.0.core.get_metadata().name.clone(),
        );
        self.0.core.register_event_dyn(event_type, &handler);
        Ok(())
    }

    /// Registers a new command.
    ///
    /// * `command`: The command definition.
    /// * `permission`: The required permission node to execute this command.
    #[api(blocking)]
    pub fn register_command(&self, command: Command, permission: String) {
        let aliases = command.names.get(1..).unwrap_or_default();
        let context = &self.0.core;
        let plugin = &context.get_metadata().name;
        match context.register_command_with_aliases(command.builder.build(), aliases, permission) {
            Ok(skipped) => {
                for alias in skipped {
                    tracing::warn!(%plugin, %alias, "Skipping occupied command alias");
                }
            }
            Err(error) => tracing::warn!(%plugin, %error, "Command registration rejected"),
        }
    }

    /// Returns a conflict instead of replacing an existing command or alias.
    #[api(since = "0.3.0", blocking)]
    pub fn try_register_command(&self, command: Command, permission: String) -> Result<(), String> {
        let aliases = command.names.get(1..).unwrap_or_default();
        self.0
            .core
            .try_register_command(command.builder.build(), aliases, permission)
    }

    /// Removes a command belonging to this plugin. Its aliases are removed too.
    #[api(since = "0.3.0", blocking)]
    #[must_use]
    pub fn unregister_command(&self, name: &str) -> bool {
        self.0.core.unregister_command(name)
    }

    /// Resends the command tree to all currently connected players.
    #[api(blocking)]
    pub fn reload_commands_for_everyone(&self) {
        self.0.core.reload_commands_for_everyone();
    }

    /// Registers a permission node with the server.
    pub fn register_permission(&self, permission: Permission) -> Result<(), String> {
        self.0.core.register_permission(permission.into())
    }

    /// Admits Java clients on these versions besides the server's own. The plugin
    /// translates their packets in the connection and packet events. Replaces this
    /// plugin's earlier list; dropped when it unloads.
    pub fn register_java_versions(&self, versions: Vec<JavaMinecraftVersion>) {
        self.0.core.register_java_versions(versions);
    }

    /// Admits Bedrock clients on these raw network protocol versions besides the server's own.
    /// Replaces this plugin's earlier list; dropped when it unloads.
    pub fn register_bedrock_versions(&self, protocols: Vec<u32>) {
        self.0.core.register_bedrock_versions(protocols);
    }

    /// Returns the path to the plugin's private data folder.
    #[must_use]
    pub fn get_data_folder(&self) -> String {
        self.0.data_folder.clone()
    }

    /// Returns the global server instance.
    #[must_use]
    pub fn get_server(&self) -> Server {
        self.0.core.server.clone()
    }

    /// Returns verified marketplace metadata if this plugin binary is signed, or none if unsigned.
    #[must_use]
    pub fn get_marketplace_metadata(&self) -> Option<MarketplaceMetadata> {
        self.0.marketplace.clone()
    }
}
