use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock, PoisonError, RwLock,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::{
    LoggerOption,
    command::{client_suggestions, node::registration::CommandScope},
    entity::player::Player,
    plugin::{
        DynEventHandler, EventRoHandler, EventRwHandler, PluginManager, PluginMetadata,
        TypedEventRoHandler, TypedEventRwHandler,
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

/// The `Context` struct represents the context of a plugin, containing metadata,
/// a server reference, and event handlers.
///
/// # Fields
/// - `metadata`: Metadata of the plugin.
/// - `server`: A reference to the server on which the plugin operates.
/// - `handlers`: A map of event handlers, wrapped in `ArcSwap` for lock-free read access across threads.
#[repr(C)]
pub struct Context {
    metadata: PluginMetadata,
    pub server: Arc<Server>,
    pub plugin_manager: Arc<PluginManager>,
    pub permission_manager: Arc<PermissionManager>,
    pub logger: Arc<OnceLock<LoggerOption>>,
    /// Set when unload begins, before removing registrations.
    command_scope: Arc<CommandScope>,
    /// Published commands and registrations still in flight at seal keep the library mapped.
    commands: AtomicBool,
    /// The write lock waits for command publication and permission inserts to finish.
    sealed: RwLock<bool>,
}
impl Context {
    /// Creates a new instance of `Context`.
    ///
    /// # Arguments
    /// - `metadata`: The metadata of the plugin.
    /// - `server`: A reference to the server.
    /// - `handlers`: A collection containing the event handlers.
    ///
    /// # Returns
    /// A new instance of `Context`.
    #[must_use]
    pub fn new(
        metadata: PluginMetadata,
        server: Arc<Server>,
        plugin_manager: Arc<PluginManager>,
        logger: Arc<OnceLock<LoggerOption>>,
    ) -> Self {
        let permission_manager = server.permission_manager.clone();
        Self {
            metadata,
            server,
            plugin_manager,
            permission_manager,
            logger,
            command_scope: Arc::new(CommandScope::default()),
            commands: AtomicBool::new(false),
            sealed: RwLock::new(false),
        }
    }

    /// Stops new command callbacks and closes registration for commands, handlers,
    /// services, loaders and client versions. Running callbacks can finish.
    pub(crate) fn close(&self) {
        // Serialize only publication with close. Never run callbacks, destroy
        // old snapshots or send packets while holding this lock.
        let _exclusive = self.sealed.write().unwrap_or_else(PoisonError::into_inner);
        self.command_scope.close();
    }

    #[must_use]
    pub(crate) fn is_closed(&self) -> bool {
        self.command_scope.is_closed()
    }

    /// Closes permission and worldgen overlay registration before final cleanup.
    pub(crate) fn seal(&self) {
        let mut sealed = self.sealed.write().unwrap_or_else(PoisonError::into_inner);
        *sealed = true;
        // No new registration can take a scope reference. Apart from this context,
        // only registrations and the commands they build can hold one.
        if Arc::strong_count(&self.command_scope) > 1 {
            self.mark_commands();
        }
    }

    #[must_use]
    pub fn is_sealed(&self) -> bool {
        *self.sealed.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Command objects can outlive the current tree or never reach it.
    pub(crate) fn mark_commands(&self) {
        self.commands.store(true, Ordering::SeqCst);
    }

    #[must_use]
    pub(crate) fn has_commands(&self) -> bool {
        self.commands.load(Ordering::SeqCst)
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

    /// Registers a new command to the server with a specified permission level.
    ///
    /// # Arguments
    /// - `node`: The command node to register.
    /// - `permission`: The permission level required to execute the command.
    pub fn register_command<P: Into<String>>(
        &self,
        node: impl Into<crate::command::node::detached::CommandDetachedNode>,
        permission: P,
    ) {
        self.register_command_with_aliases(node, &[], permission);
    }

    /// Registers a command and its aliases. Extensions of the same command require
    /// every distinct root permission and all custom requirements. For example,
    /// register both `/shop list` and `/shop edit` with `shop:use`, then add
    /// `.requires("shop:edit")` to the `edit` child.
    ///
    /// For redirects to plugin commands, use `tree.command_global_id(name)` on
    /// the original snapshot. Local IDs are valid only for the root and built-ins.
    pub fn register_command_with_aliases<P: Into<String>>(
        &self,
        node: impl Into<crate::command::node::detached::CommandDetachedNode>,
        aliases: &[String],
        permission: P,
    ) {
        let scope = {
            let sealed = self.sealed.read().unwrap_or_else(PoisonError::into_inner);
            if *sealed {
                return;
            }
            Arc::clone(&self.command_scope)
        };
        // Keep the scope until even the original arguments and losing candidates
        // have been dropped, without running plugin destructors under the lock.
        self.register_command_in_scope(&scope, node, aliases, permission);
    }

    fn register_command_in_scope(
        &self,
        scope: &Arc<CommandScope>,
        node: impl Into<crate::command::node::detached::CommandDetachedNode>,
        aliases: &[String],
        permission: impl Into<String>,
    ) {
        if scope.is_closed() {
            return;
        }
        let permission = permission.into();

        let full_permission_node = if permission.contains(':') {
            permission
        } else {
            format!("{}:{permission}", self.metadata.name)
        };

        let mut node = node.into();
        node.meta.source = Some(self.metadata.name.clone());
        let dispatcher = &self.server.command_dispatcher;
        let targets = match dispatcher.load().tree.plugin_redirect_targets(&node) {
            Ok(targets) => targets,
            Err(target) => {
                tracing::warn!(plugin = %self.metadata.name, ?target, "Use a global ID for a dynamic command redirect");
                return;
            }
        };
        loop {
            if scope.is_closed() {
                return;
            }
            let current = dispatcher.load_full();
            if targets
                .iter()
                .any(|id| current.tree.resolve((*id).into()).is_none())
            {
                tracing::warn!(plugin = %self.metadata.name, "Command redirect target was removed");
                return;
            }
            let mut next = (*current).clone();
            let conflicts = match next.register_owned(
                scope,
                node.clone(),
                aliases,
                Some(&full_permission_node),
            ) {
                Ok(conflicts) => conflicts,
                Err(name) => {
                    tracing::warn!(plugin = %self.metadata.name, %name, "Command already registered");
                    return;
                }
            };
            let next = Arc::new(next);
            let sealed = self.sealed.read().unwrap_or_else(PoisonError::into_inner);
            if *sealed || scope.is_closed() {
                return;
            }
            let previous = dispatcher.compare_and_swap(&current, next.clone());
            let published = Arc::ptr_eq(&previous, &current);
            if published {
                self.mark_commands();
            }
            drop(sealed);
            // Even a losing candidate can own plugin destructors.
            drop(next);
            if !published {
                continue;
            }
            for alias in conflicts {
                tracing::warn!(plugin = %self.metadata.name, %alias, "Skipping occupied command alias");
            }
            break;
        }
        self.reload_commands_for_everyone();
    }

    /// Remove this load's command and aliases. Foreign names are ignored.
    pub fn unregister_command(&self, name: &str) {
        if self.remove_commands(Some(name)) {
            self.reload_commands_for_everyone();
        }
    }

    fn remove_commands(&self, name: Option<&str>) -> bool {
        let dispatcher = &self.server.command_dispatcher;
        loop {
            let current = dispatcher.load_full();
            let mut next = (*current).clone();
            let changed = match name {
                Some(name) => next.unregister_owned(&self.command_scope, name),
                None => next.unregister_owner(&self.command_scope),
            };
            if !changed {
                return false;
            }
            let next = Arc::new(next);
            let previous = dispatcher.compare_and_swap(&current, next.clone());
            if Arc::ptr_eq(&previous, &current) {
                current.retire_removed(&next);
                return true;
            }
        }
    }

    pub(crate) fn retire_commands(&self) {
        if self.has_commands() {
            self.remove_commands(None);
        }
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
        for world in self.server.worlds.load().iter() {
            for player in world.players.load().iter() {
                self.reload_commands_for(player);
            }
        }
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
        let sealed = self.sealed.read().unwrap_or_else(PoisonError::into_inner);
        if *sealed {
            return Err(format!("Plugin {} is unloading", self.metadata.name));
        }
        self.permission_manager.register_permission(permission)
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
        self.plugin_manager
            .register_dyn_if(event_type, handler, || !self.is_closed());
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
