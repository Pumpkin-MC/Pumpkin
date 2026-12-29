use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, PoisonError, RwLock,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::{
    LoggerOption,
    command::CommandDispatcher,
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
    /// Set when unload starts: handlers, services and loaders are refused from then on.
    closed: AtomicBool,
    /// A dispatcher snapshot may keep the plugin code alive after unload.
    commands: AtomicBool,
    /// Set before unload's last sweep, after `on_unload`: commands and permissions are refused.
    /// A lock: sealing waits for in-flight command and permission registrations.
    sealed: RwLock<bool>,
    loading_commands: AtomicBool,
    /// During this plugin's load, tracks whether a recipe broadcast is pending.
    recipe_batch: Mutex<Option<bool>>,
}
pub(crate) struct RecipeSyncBatchGuard<'a>(&'a Context);

impl Drop for RecipeSyncBatchGuard<'_> {
    fn drop(&mut self) {
        let pending = self
            .0
            .recipe_batch
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if pending == Some(true) {
            self.0.server.sync_dynamic_recipes_to_players();
        }
    }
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
            closed: AtomicBool::new(false),
            commands: AtomicBool::new(false),
            sealed: RwLock::new(false),
            loading_commands: AtomicBool::new(false),
            recipe_batch: Mutex::new(None),
        }
    }

    /// Refuses further handlers, services and loaders, set before unload takes them off.
    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }

    #[must_use]
    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Refuses further commands and permissions, set before unload's last sweep of them.
    pub(crate) fn seal(&self) {
        *self.sealed.write().unwrap_or_else(PoisonError::into_inner) = true;
    }

    #[must_use]
    pub fn is_sealed(&self) -> bool {
        *self.sealed.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Library must stay loaded: the command tree holds its code.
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

    pub(crate) fn begin_command_registration(&self) {
        self.loading_commands.store(true, Ordering::SeqCst);
    }

    pub(crate) fn finish_command_registration(&self) {
        self.loading_commands.store(false, Ordering::SeqCst);
        if self.has_commands() && !self.is_sealed() {
            self.reload_commands_for_everyone();
        }
    }

    pub fn register_command_with_aliases<P: Into<String>>(
        &self,
        node: impl Into<crate::command::node::detached::CommandDetachedNode>,
        aliases: &[String],
        permission: P,
    ) {
        if let Err(reason) = self.try_register_command(node.into(), aliases, permission.into()) {
            tracing::warn!(plugin = %self.metadata.name, "Could not register command: {reason}");
        }
    }

    /// Registers a command and its aliases atomically, without merging into another owner.
    pub fn try_register_command(
        &self,
        mut node: crate::command::node::detached::CommandDetachedNode,
        aliases: &[String],
        permission: String,
    ) -> Result<(), String> {
        let mut names = std::collections::HashSet::new();
        for name in
            std::iter::once(node.meta.literal.as_ref()).chain(aliases.iter().map(String::as_str))
        {
            if name.starts_with("///")
                || name.trim_start_matches('/').is_empty()
                || name.contains(char::is_whitespace)
            {
                return Err(format!("Invalid command name '{name}'"));
            }
            let name = name.to_ascii_lowercase();
            if !names.insert(name.clone()) {
                return Err(format!("Duplicate command name '{name}'"));
            }
            if let Some(alternate) = CommandDispatcher::alternate_slash_name(&name)
                && !names.insert(alternate.clone())
            {
                return Err(format!("Duplicate command name '{alternate}'"));
            }
        }
        let permission = if permission.contains(':') {
            permission
        } else {
            format!("{}:{permission}", self.metadata.name)
        };
        node.meta.source = Some(self.metadata.name.clone());
        node.owned.requirements.0.insert(0, permission.into());

        let mut result = Ok(());
        let sealed = self.sealed.read().unwrap_or_else(PoisonError::into_inner);
        if *sealed {
            return Err("Plugin is unloading".to_owned());
        }
        self.server.command_dispatcher.rcu(|dispatcher| {
            if let Some(name) = names.iter().find(|name| dispatcher.has_command(name)) {
                result = Err(format!("Command '{name}' is already registered"));
                return Arc::clone(dispatcher);
            }
            self.mark_commands();
            let mut updated = (**dispatcher).clone();
            updated.register_with_aliases(node.clone(), aliases);
            result = Ok(());
            Arc::new(updated)
        });
        drop(sealed);
        result?;
        // The command becomes executable immediately. Only client sync waits for on_load.
        if !self.loading_commands.load(Ordering::SeqCst) {
            self.reload_commands_for_everyone();
        }
        Ok(())
    }

    pub fn unregister_command(&self, name: &str) {
        self.try_unregister_command(name);
    }

    /// Removes only commands belonging to this plugin, including their aliases.
    pub fn try_unregister_command(&self, name: &str) -> bool {
        let mut removed = false;
        self.server.command_dispatcher.rcu(|dispatcher| {
            let primary = dispatcher.primary_command_name(name);
            removed = !self.is_sealed()
                && dispatcher.tree.get(&primary).is_some_and(|id| {
                    dispatcher.tree[id].meta.source.as_deref() == Some(self.metadata.name.as_str())
                });
            if !removed {
                return Arc::clone(dispatcher);
            }
            let mut updated = (**dispatcher).clone();
            updated.deactivate_plugin_command_and_aliases(&primary);
            Arc::new(updated)
        });
        if removed && !self.loading_commands.load(Ordering::SeqCst) {
            self.reload_commands_for_everyone();
        }
        removed
    }

    pub(crate) fn unregister_commands(&self) {
        // A joining player may have seen a command removed again before on_load failed.
        let was_loading = self.loading_commands.swap(false, Ordering::SeqCst);
        if !self.has_commands() {
            return;
        }
        let mut removed = false;
        self.server.command_dispatcher.rcu(|dispatcher| {
            removed = dispatcher
                .commands_from_source(&self.metadata.name)
                .next()
                .is_some();
            if !removed {
                return Arc::clone(dispatcher);
            }
            let mut updated = (**dispatcher).clone();
            updated.deactivate_commands_from_source(&self.metadata.name);
            Arc::new(updated)
        });
        if removed || was_loading {
            self.reload_commands_for_everyone();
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

    pub(crate) fn invalidate_recipe_permissions(&self) {
        for player in self.server.player_list() {
            player.invalidate_recipe_permissions();
        }
    }

    pub(crate) fn begin_recipe_sync_batch(&self) -> RecipeSyncBatchGuard<'_> {
        *self
            .recipe_batch
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(false);
        RecipeSyncBatchGuard(self)
    }

    /// Coalesce registrations during this plugin's load, including calls from its worker tasks.
    pub fn sync_recipes(&self) {
        if let Some(pending) = self
            .recipe_batch
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            *pending = true;
            return;
        }
        self.server.sync_dynamic_recipes_to_players();
    }

    /// Keep recipe mutations inside the same unload boundary as permission registration.
    pub fn with_recipe_registration(&self, register: impl FnOnce() -> bool) -> bool {
        let sealed = self.sealed.read().unwrap_or_else(PoisonError::into_inner);
        !*sealed && register()
    }

    /// Removes every dynamic recipe this plugin registered and refreshes online recipe books.
    pub(crate) fn unregister_recipes(&self) {
        if self
            .server
            .recipe_manager
            .remove_plugin_recipes(self.metadata.name.as_str())
            > 0
        {
            self.sync_recipes();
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
        let command_dispatcher = self.server.command_dispatcher.load();
        player.refresh_commands(&self.server, &command_dispatcher);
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
        self.permission_manager.register_permission(permission)?;
        drop(sealed);
        self.invalidate_recipe_permissions();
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
        use super::events::player::{PlayerInventorySlotChangeEvent, PlayerPermissionCheckEvent};

        // A late subscriber needs the state before the first interaction.
        let registration =
            (event_type == PlayerInventorySlotChangeEvent::get_name_static()).then(|| {
                self.plugin_manager
                    .slot_listener_registration
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            });
        if registration.is_some()
            && !self
                .plugin_manager
                .has_handlers::<PlayerInventorySlotChangeEvent>()
            && !self.is_closed()
        {
            for player in self.server.get_all_players() {
                player.snapshot_inventory_slots();
            }
        }
        self.plugin_manager
            .register_dyn_if(event_type, handler, || !self.is_closed());
        if event_type == PlayerPermissionCheckEvent::get_name_static() {
            self.invalidate_recipe_permissions();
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
