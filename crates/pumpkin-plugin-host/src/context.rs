use crate::{HostResult, permission::Permission};
use pumpkin_core::{
    command::{
        argument_builder::{
            ArgumentBuilder, CommandArgumentBuilder, LiteralArgumentBuilder,
            RequiredArgumentBuilder, command,
        },
        node::{CommandExecutor, detached::DetachedNode},
        suggestion::provider::SuggestionProvider,
    },
    plugin::DynEventHandler,
};
use pumpkin_macros::api;
use ref_cast::RefCast;
use std::sync::{Arc, Weak};

pub const API_SINCE: &str = "0.1.0";

pub struct WasmCommand {
    pub names: Vec<String>,
    pub builder: CommandArgumentBuilder,
}

impl WasmCommand {
    #[must_use]
    pub fn new(names: Vec<String>, description: String) -> Self {
        let primary = names.first().cloned().unwrap_or_default();
        let builder = command(primary, description);
        Self { names, builder }
    }

    #[must_use]
    pub fn then(mut self, child: WasmCommandNode) -> Self {
        self.builder = self.builder.then(child.into_detached_node());
        self
    }

    #[must_use]
    pub fn executes(mut self, executor: impl CommandExecutor + 'static) -> Self {
        self.builder = self.builder.executes(executor);
        self
    }
}

pub enum WasmCommandNode {
    Literal(LiteralArgumentBuilder),
    Argument(RequiredArgumentBuilder),
}

impl WasmCommandNode {
    #[must_use]
    pub fn then(self, child: Self) -> Self {
        match self {
            Self::Literal(b) => Self::Literal(b.then(child.into_detached_node())),
            Self::Argument(b) => Self::Argument(b.then(child.into_detached_node())),
        }
    }

    #[must_use]
    pub fn executes(self, executor: impl CommandExecutor + 'static) -> Self {
        match self {
            Self::Literal(b) => Self::Literal(b.executes(executor)),
            Self::Argument(b) => Self::Argument(b.executes(executor)),
        }
    }

    #[must_use]
    pub fn suggests(self, provider: impl SuggestionProvider + 'static) -> Self {
        match self {
            Self::Literal(b) => Self::Literal(b),
            Self::Argument(b) => Self::Argument(b.suggests(provider)),
        }
    }

    #[must_use]
    pub fn into_detached_node(self) -> DetachedNode {
        match self {
            Self::Literal(b) => DetachedNode::Literal(b.build()),
            Self::Argument(b) => DetachedNode::Argument(b.build()),
        }
    }
}

#[api(resource = "server")]
pub type Server = Arc<pumpkin_core::server::Server>;
#[api(import = "event", name = "event-type")]
pub type EventType = &'static str;
#[api(import = "event", name = "event-priority")]
pub type EventPriority = pumpkin_core::plugin::api::events::EventPriority;
#[api(resource = "command")]
pub type Command = WasmCommand;
#[api(import = "player", name = "java-minecraft-version")]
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

#[api(resource = "context", mapped)]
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
        self.0
            .core
            .register_command_with_aliases(command.builder.build(), aliases, permission);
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
