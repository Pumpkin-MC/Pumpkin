use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

use crate::{
    LoggerOption,
    command::{
        CommandDispatcher, client_suggestions,
        node::{
            detached::CommandDetachedNode,
            registration::{CommandScope, RegistrationError},
        },
    },
    entity::player::Player,
    plugin::{
        DynEventHandler, EventRoHandler, EventRwHandler, PluginManager, PluginMetadata,
        TypedEventRoHandler, TypedEventRwHandler,
        player::player_command_send::PlayerCommandSendEvent,
    },
    plugin_log,
    server::Server,
};
use pumpkin_util::{
    PermissionLvl,
    permission::{Permission, PermissionManager},
};
use tracing::Level;

use tracing_subscriber::{fmt, layer::SubscriberExt, util::SubscriberInitExt};

use super::{EventPriority, Payload};

/// Observes one plugin load without exposing its registration authority or
/// keeping its native context alive.
#[derive(Clone)]
pub struct PluginLifetime {
    sealed: Arc<Mutex<bool>>,
}

impl PluginLifetime {
    /// Whether the plugin manager has started its final registration sweep.
    #[must_use]
    pub fn is_sealed(&self) -> bool {
        *self.sealed.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The plugin manager issues a separate context for each load. Registrations
/// belong to that load even if a later plugin reuses the same name.
#[repr(C)]
pub struct Context {
    metadata: PluginMetadata,
    pub server: Arc<Server>,
    pub plugin_manager: Arc<PluginManager>,
    pub permission_manager: Arc<PermissionManager>,
    pub logger: Arc<OnceLock<LoggerOption>>,
    pub(in crate::plugin) commands: Arc<CommandScope>,
    /// Serializes the last permission sweep with permission registration.
    pub(in crate::plugin) lifetime: PluginLifetime,
}
impl Context {
    #[must_use]
    pub(in crate::plugin) fn new(
        metadata: PluginMetadata,
        server: Arc<Server>,
        plugin_manager: Arc<PluginManager>,
        logger: Arc<OnceLock<LoggerOption>>,
    ) -> Self {
        let permission_manager = server.permission_manager.clone();
        Self {
            commands: Arc::new(CommandScope::new(&metadata.name)),
            metadata,
            server,
            plugin_manager,
            permission_manager,
            logger,
            lifetime: PluginLifetime {
                sealed: Arc::new(Mutex::new(false)),
            },
        }
    }

    /// Stop admission before waiting for child plugins or invoking `on_unload`.
    pub(in crate::plugin) fn close(&self) -> Option<Arc<CommandDispatcher>> {
        self.server.command_dispatcher.close(&self.commands)
    }

    #[must_use]
    pub(crate) fn is_closed(&self) -> bool {
        self.commands.is_closed()
    }

    /// Prevent permission registration past the final sweep.
    pub(in crate::plugin) fn seal(&self) {
        *self
            .lifetime
            .sealed
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = true;
    }

    #[must_use]
    pub const fn get_metadata(&self) -> &PluginMetadata {
        &self.metadata
    }

    /// Retrieves the data folder path for the plugin, creating it if it does not exist.
    ///
    /// # Returns
    /// A string representing the path to the data folder.
    #[must_use]
    pub fn get_data_folder(&self) -> PathBuf {
        let path = Path::new("plugins").join("data").join(&self.metadata.name);
        if !path.exists() {
            let _ = fs::create_dir_all(&path);
        }
        path
    }

    /// Asynchronously retrieves a player by their name.
    ///
    /// # Arguments
    /// - `player_name`: The name of the player to retrieve.
    ///
    /// # Returns
    /// An optional reference to the player if found, or `None` if not.
    #[must_use]
    pub fn get_player_by_name(&self, player_name: &str) -> Option<Arc<Player>> {
        self.server.get_player_by_name(player_name)
    }

    /// Registers a service with the plugin context.
    ///
    /// This method allows you to associate a service instance with a given name,
    /// making it available for retrieval by plugins or other components.
    /// The service must be wrapped in an `Arc` and implement `Payload`.
    ///
    /// # Arguments
    ///
    /// * `name` - The unique name to register the service under.
    /// * `service` - The service instance to register, wrapped in an `Arc`.
    ///
    /// # Example
    ///
    /// ```ignore
    /// context.register_service("my_service", Arc::new(MyService::new())).await;
    /// ```
    pub async fn register_service<N: Into<String>, T: Payload + 'static>(
        &self,
        name: N,
        service: Arc<T>,
    ) {
        // Owner recorded: unloading it takes the service off again
        let service = crate::plugin::Service {
            owner: self.metadata.name.clone(),
            payload: service,
        };
        let mut services = self.plugin_manager.services.write().await;
        // Checked under the sweep's lock: no insert can land after it
        if self.is_closed() {
            return;
        }
        services.insert(name.into(), service);
    }

    /// Admits these Java client versions for this plugin, replacing its earlier set.
    pub fn register_java_versions(
        &self,
        versions: impl IntoIterator<Item = pumpkin_util::version::JavaMinecraftVersion>,
    ) {
        self.plugin_manager
            .java_versions
            .register_if(&self.metadata.name, versions, || !self.is_closed());
    }

    /// Admits these Bedrock protocol numbers for this plugin, replacing its earlier set.
    pub fn register_bedrock_versions(&self, protocols: impl IntoIterator<Item = u32>) {
        self.plugin_manager
            .bedrock_versions
            .register_if(&self.metadata.name, protocols, || !self.is_closed());
    }

    /// Retrieves a registered service by name and type.
    ///
    /// This method attempts to fetch a service previously registered under the given name,
    /// and downcasts it to the requested type using name-based type checking.
    /// Returns `Some(Arc<T>)` if the service exists and the type matches, or `None` otherwise.
    ///
    /// This method is safe to use across compilation boundaries as it uses string-based
    /// type identification instead of `TypeId`.
    ///
    /// # Arguments
    ///
    /// * `name` - The name of the service to retrieve.
    ///
    /// # Returns
    ///
    /// An `Option<Arc<T>>` containing the service if found and type matches, or `None`.
    ///
    /// # Example
    ///
    /// ```ignore
    /// if let Some(service) = context.get_service::<MyService>("my_service").await {
    ///     // Use the service
    /// }
    /// ```
    pub async fn get_service<T: Payload + 'static>(&self, name: &str) -> Option<Arc<T>> {
        let services = self.plugin_manager.services.read().await;
        let service = Arc::clone(services.get(name)?);
        <dyn Payload>::downcast_arc::<T>(service)
    }

    /// Register a command. A leading slash also registers its alternate spelling.
    ///
    /// # Errors
    /// See [`Self::register_command_with_aliases`] for conflict and extension rules.
    pub fn register_command(
        &self,
        node: impl Into<CommandDetachedNode>,
        permission: impl Into<String>,
    ) -> Result<Vec<String>, RegistrationError> {
        self.register_command_with_aliases(node, &[], permission)
    }

    /// Register a command and return any aliases skipped due to name conflicts.
    /// Only this load may extend its roots. Extensions share all distinct root
    /// permissions. Put stricter requirements on individual children.
    ///
    /// Declare an argument and all its children together. Existing literal paths
    /// can be extended, but parsers cannot be merged. For redirects use
    /// `tree.command_global_id(name)`, a builder's global ID or `Redirection::Root`.
    ///
    /// # Errors
    /// Returns [`RegistrationError`] if the context is closed, the primary is
    /// occupied, or a node or redirect is invalid. Rejections leave the tree intact.
    pub fn register_command_with_aliases(
        &self,
        node: impl Into<CommandDetachedNode>,
        aliases: &[String],
        permission: impl Into<String>,
    ) -> Result<Vec<String>, RegistrationError> {
        if self.is_closed() || self.lifetime.is_sealed() {
            return Err(RegistrationError::Closed);
        }
        let permission = permission.into();
        let permission = if permission.contains(':') {
            permission
        } else {
            format!("{}:{permission}", self.metadata.name)
        };
        // Conversion and destruction of plugin-owned arguments can run user code.
        let node = node.into();
        self.server
            .command_dispatcher
            .register(&self.commands, &node, aliases, Some(&permission))
    }

    /// Remove this load's command and aliases. Foreign names are ignored.
    #[must_use]
    pub fn unregister_command(&self, name: &str) -> bool {
        self.server
            .command_dispatcher
            .unregister(&self.commands, name)
    }

    /// Removes every permission node this plugin registered, so it is free again
    pub(crate) fn unregister_permissions(&self) {
        self.permission_manager
            .unregister_namespace(&self.metadata.name);
    }

    /// Removes the worldgen overlays this plugin added to any world.
    pub(crate) fn unregister_worldgen_overlays(&self) {
        use pumpkin_world::generation::generator::WorldGenerator;

        let owner = self.metadata.name.as_str();
        for world in self.server.worlds.load().iter() {
            world.level.world_gen.rcu(|current| {
                let WorldGenerator::Hybrid(hybrid) = &**current else {
                    return Arc::clone(current);
                };
                hybrid
                    .without_overlays(|overlay| overlay.owner.as_deref() == Some(owner))
                    .map_or_else(
                        || Arc::clone(current),
                        |next| Arc::new(WorldGenerator::Hybrid(Box::new(next))),
                    )
            });
        }
    }

    /// Reloads (resends) all commands for all currently online players.
    pub fn reload_commands_for_everyone(&self) {
        self.server.send_command_lists();
    }

    /// Reloads (resends) all commands for a particular player on the server.
    ///
    /// # Arguments
    /// - `player`: The player for which the commands will be reloaded.
    pub fn reload_commands_for(&self, player: &Arc<Player>) {
        client_suggestions::send_commands(player, &self.server);
    }

    /// Register a permission for this plugin
    pub fn register_permission(&self, permission: Permission) -> Result<(), String> {
        // Ensure the permission has the correct namespace
        if !permission
            .node
            .starts_with(&format!("{}:", self.metadata.name))
        {
            return Err(format!(
                "Permission {} must use the plugin's namespace ({})",
                permission.node, self.metadata.name
            ));
        }

        // Held across the insert, so the last sweep comes after it
        let sealed = self
            .lifetime
            .sealed
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if *sealed {
            return Err(format!("Plugin {} is unloading", self.metadata.name));
        }
        self.permission_manager.register_permission(permission)?;
        self.server.command_dispatcher.invalidate();
        Ok(())
    }

    /// Check if a player has a permission
    #[must_use]
    pub fn player_has_permission(&self, player_uuid: &uuid::Uuid, permission: &str) -> bool {
        // If the player isn't online, we need to find their op level
        let player_op_level = self
            .server
            .get_player_by_uuid(*player_uuid)
            .map_or(PermissionLvl::Zero, |player| player.permission_lvl.load());

        self.permission_manager
            .has_permission(player_uuid, permission, player_op_level)
    }

    /// Registers an event handler for a specific event type.
    ///
    /// The handler may only read, not modify the event payload.
    /// All nonblocking handlers are ran concurrently, after the
    /// blocking ones are done.
    ///
    /// # Type Parameters
    /// - `E`: The event type that the handler will respond to.
    /// - `H`: The type of the event handler.
    ///
    /// # Arguments
    /// - `handler`: A reference to the event handler.
    /// - `priority`: The priority of the event handler.
    ///
    /// # Constraints
    /// The handler must implement the `EventRoHandler<E>` trait.
    pub fn register_event_nonblocking<E: Payload + 'static, H>(
        &self,
        handler: Arc<H>,
        priority: EventPriority,
    ) where
        H: EventRoHandler<E> + 'static,
    {
        let handler: Arc<dyn DynEventHandler> = Arc::new(TypedEventRoHandler {
            handler,
            priority,
            source: Some(self.metadata.name.clone()),
            _phantom: std::marker::PhantomData,
        });
        self.register_event_dyn(E::get_name_static(), &handler);
    }

    /// Registers an event handler for a specific event type.
    ///
    /// The handler is permitted to modify the event payload.
    /// Blocking handlers are run sequentially, before any
    /// non-blocking ones.
    ///
    /// # Type Parameters
    /// - `E`: The event type that the handler will respond to.
    /// - `H`: The type of the event handler.
    ///
    /// # Arguments
    /// - `handler`: A reference to the event handler.
    /// - `priority`: The priority of the event handler.
    ///
    /// # Constraints
    /// The handler must implement the `EventRwHandler<E>` trait.
    pub fn register_event_blocking<E: Payload + 'static, H>(
        &self,
        handler: Arc<H>,
        priority: EventPriority,
    ) where
        H: EventRwHandler<E> + 'static,
    {
        let handler: Arc<dyn DynEventHandler> = Arc::new(TypedEventRwHandler {
            handler,
            priority,
            source: Some(self.metadata.name.clone()),
            _phantom: std::marker::PhantomData,
        });
        self.register_event_dyn(E::get_name_static(), &handler);
    }

    /// Registers an event handler for a specific event type.
    ///
    /// # Type Parameters
    /// - `H`: The type of the event handler.
    ///
    /// # Arguments
    /// - `handler`: A reference to the event handler.
    /// - `priority`: The priority of the event handler.
    ///
    /// # Constraints
    /// The handler must implement the `DynEventHandler` trait.
    pub fn register_event_dyn(&self, event_type: &'static str, handler: &Arc<dyn DynEventHandler>) {
        let registered = self
            .plugin_manager
            .register_dyn_if(event_type, handler, || !self.is_closed());
        if registered
            && event_type == PlayerCommandSendEvent::get_name_static()
            && handler.is_blocking()
        {
            self.server.command_dispatcher.invalidate();
        }
    }

    /// Registers a custom plugin loader that can load additional plugin types.
    ///
    /// This method allows plugins to extend the server with support for loading
    /// plugins in different formats (e.g., Lua, JavaScript, Python). When a new
    /// loader is registered, the plugin manager will automatically attempt to load
    /// any previously unloadable files in the plugins directory with this new loader.
    ///
    /// # Arguments
    /// - `loader`: The custom plugin loader implementation to register.
    ///
    /// # Returns
    /// What happened to the files waiting for a loader. From `on_load` that is
    /// [`LoaderRetry::Pending`](crate::plugin::LoaderRetry::Pending): they may depend on this
    /// plugin, so they load after this call returns.
    ///
    /// # Example
    ///
    /// ```ignore
    /// // Create and register a custom Lua plugin loader
    /// let lua_loader = Arc::new(LuaPluginLoader::new());
    /// context.register_plugin_loader(lua_loader).await;
    /// ```
    pub async fn register_plugin_loader(
        &self,
        loader: Arc<dyn crate::plugin::loader::PluginLoader>,
    ) -> crate::plugin::LoaderRetry {
        self.plugin_manager
            .add_owned_loader(&self.server, Some(self), loader)
            .await
    }

    /// Initializes logging via the tracing crate for the plugin.
    pub fn init_log(&self) {
        if let Some(Some((_logger_impl, level, config))) = self.logger.get() {
            let fmt_layer = fmt::layer()
                .with_writer(std::io::stderr)
                .with_ansi(config.color)
                .with_ansi_sanitization(false)
                .with_target(config.target)
                .with_thread_names(config.threads)
                .with_thread_ids(config.thread_ids);

            if config.timestamp {
                let fmt_layer = fmt_layer.with_timer(fmt::time::UtcTime::new(
                    time::macros::format_description!(
                        "[year]-[month]-[day] [hour]:[minute]:[second]"
                    ),
                ));
                let _ = tracing_subscriber::registry()
                    .with(*level)
                    .with(fmt_layer)
                    .try_init();
            } else {
                let fmt_layer = fmt_layer.without_time();
                let _ = tracing_subscriber::registry()
                    .with(*level)
                    .with(fmt_layer)
                    .try_init();
            }
        }
    }

    pub fn log(&self, message: impl std::fmt::Display) {
        let level = if let Some(Some((_, level, _))) = self.logger.get() {
            level.into_level().unwrap_or(Level::INFO)
        } else {
            Level::INFO
        };
        plugin_log!(level, &self.metadata.name, "{}", message);
    }
}
