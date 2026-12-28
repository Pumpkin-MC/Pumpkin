use std::{
    collections::{HashMap, HashSet},
    panic::AssertUnwindSafe,
    path::PathBuf,
    sync::Arc,
};

use futures::FutureExt;
use tracing::{error, warn};

use super::{
    BoxFuture, Context, DynEventHandler, HANDLER_DRAIN_POLL, HANDLER_DRAIN_TIMEOUT,
    INITIALIZING_PLUGIN, LoadedPlugin, ManagerError, Payload, PendingLibrary, Plugin, PluginId,
    PluginManager, PluginMetadata, PluginState, PluginStatus, UNLOADING_PLUGINS,
    loader::{LoaderError, PluginLoader},
};

/// Handlers, services and loaders taken off a plugin. Their code lives in its library.
pub(super) struct Registrations {
    pub(super) handlers: Vec<Arc<dyn DynEventHandler>>,
    pub(super) services: Vec<Arc<dyn Payload>>,
    pub(super) loaders: Vec<Arc<dyn PluginLoader>>,
}

impl Registrations {
    /// Any count above ours: a running event, a service holder, or a plugin from that loader.
    // TODO: a `Weak` upgraded between this check and the drop outlives the library. Requiring
    // no `Weak` instead would keep every plugin that holds one to its own service resident
    pub(super) fn in_use(&self) -> bool {
        self.handlers.iter().any(|h| Arc::strong_count(h) > 1)
            || self.services.iter().any(|s| Arc::strong_count(s) > 1)
            || self.loaders.iter().any(|l| Arc::strong_count(l) > 1)
    }

    pub(super) fn extend(&mut self, other: Self) {
        self.handlers.extend(other.handlers);
        self.services.extend(other.services);
        self.loaders.extend(other.loaders);
    }
}

pub(super) struct RetiredPlugin {
    registrations: Registrations,
    children_resident: bool,
}

struct ReloadSnapshot {
    active: Vec<u64>,
    resident: HashSet<u64>,
}

impl ReloadSnapshot {
    fn is_current(&self, plugins: &[LoadedPlugin]) -> bool {
        plugins
            .iter()
            .filter(|p| p.is_active)
            .map(|p| p.token)
            .eq(self.active.iter().copied())
    }
}

/// Ends an unload's claim on its record, however the unload returns.
pub(super) struct UnloadGuard<'a> {
    pub(super) manager: &'a PluginManager,
    pub(super) token: u64,
}

impl Drop for UnloadGuard<'_> {
    fn drop(&mut self) {
        let mut plugins = self
            .manager
            .plugins
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(plugin) = plugins.iter_mut().find(|p| p.token == self.token) {
            plugin.unloading = false;
        }
        drop(plugins);
        self.manager.state_notify.notify_waiters();
    }
}

impl PluginManager {
    /// Unload all loaded plugins
    pub async fn unload_all_plugins(self: &Arc<Self>) -> Result<(), ManagerError> {
        self.unload_active_plugins(false, |_| true).await.1
    }

    /// The active plugins matching `filter` with their files, dependents before what they depend on
    pub(super) fn unload_order(
        &self,
        filter: impl Fn(&LoadedPlugin) -> bool,
    ) -> Vec<(String, PathBuf)> {
        let selected: Vec<(String, Vec<String>, PathBuf)> = {
            let plugins = self
                .plugins
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            plugins
                .iter()
                .filter(|p| p.is_active && filter(p))
                .map(|p| {
                    (
                        p.metadata.name.clone(),
                        p.metadata.dependencies.clone(),
                        p.path.clone(),
                    )
                })
                .collect()
        };

        // Dependencies outside the selection stay loaded, so they don't take part
        // TODO: order plugins from another plugin's loader before that owner, its unload takes
        // them along even while a dependent of theirs still runs
        let names: HashSet<&String> = selected.iter().map(|(name, _, _)| name).collect();
        let relations: Vec<(String, Vec<String>)> = selected
            .iter()
            .map(|(name, deps, _)| {
                let inside = deps.iter().filter(|dep| names.contains(dep)).cloned();
                (name.clone(), inside.collect())
            })
            .collect();
        let mut paths: HashMap<String, PathBuf> = selected
            .iter()
            .map(|(name, _, path)| (name.clone(), path.clone()))
            .collect();
        let (mut order, skipped) = Self::topological_sort(&relations);
        // Only a cycle can skip one, the relations name no plugin outside the selection
        if let Some((_, reason)) = skipped.first() {
            warn!("Unloading plugins in listed order: {reason}");
            return selected
                .into_iter()
                .map(|(name, _, path)| (name, path))
                .collect();
        }
        order.reverse();
        order
            .into_iter()
            .filter_map(|name| paths.remove(&name).map(|path| (name, path)))
            .collect()
    }

    /// Unload the active plugins matching `filter`, reporting the first failure and the
    /// plugins whose unload completed.
    /// `keep_resident`: leave one running that became resident since `filter` ran.
    pub(super) async fn unload_active_plugins(
        self: &Arc<Self>,
        keep_resident: bool,
        filter: impl Fn(&LoadedPlugin) -> bool,
    ) -> (HashSet<String>, Result<(), ManagerError>) {
        let plugin_names = self.unload_order(filter).into_iter().map(|(name, _)| name);

        // Keep unloading the rest even if one fails, but report the failure so a caller
        // like `reload_all_plugins` does not rescan while a plugin's resources are still resident
        let mut unloaded = HashSet::new();
        let mut first_error = None;
        for name in plugin_names {
            match self.unload(&name, None, keep_resident).await {
                Ok(()) => {
                    unloaded.insert(name);
                }
                // Unloaded all the same, its library is only kept
                Err(e) if e.is_library_in_use() => {
                    warn!("Plugin {name}: {e}");
                    unloaded.insert(name);
                }
                // Gone already, e.g. with the owner of its loader
                Err(ManagerError::PluginNotFound(_)) => {}
                Err(e) => {
                    error!("Failed to unload plugin {name}: {e}");
                    first_error.get_or_insert(e);
                }
            }
        }

        (unloaded, first_error.map_or(Ok(()), Err))
    }

    pub(super) fn reload_order(&self) -> Vec<(String, PathBuf)> {
        let snapshot = self.reload_snapshot();
        self.unload_order(|p| !snapshot.resident.contains(&p.token))
    }

    fn reload_snapshot(&self) -> ReloadSnapshot {
        let loads: Vec<_> = self
            .plugins
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|p| p.is_active)
            .map(|p| (p.token, p.loader_owner, Arc::clone(&p.loader)))
            .collect();

        // Call loaders outside the lock. Visiting children first propagates residency to owners.
        let active = loads.iter().map(|&(token, _, _)| token).collect();
        let mut resident = HashSet::new();
        for (token, owner, loader) in loads.into_iter().rev() {
            if resident.contains(&token) || !loader.can_unload() {
                resident.insert(token);
                resident.extend(owner);
            }
        }
        ReloadSnapshot { active, resident }
    }

    /// Unload a plugin by name
    pub fn unload_plugin<'a>(
        self: &'a Arc<Self>,
        name: &'a str,
    ) -> BoxFuture<'a, Result<(), ManagerError>> {
        self.unload_boxed(name, None)
    }

    // Boxed: the unload task unloads children through it, an opaque future would be a cycle
    pub(super) fn unload_boxed<'a>(
        self: &'a Arc<Self>,
        name: &'a str,
        load: Option<u64>,
    ) -> BoxFuture<'a, Result<(), ManagerError>> {
        Box::pin(self.unload(name, load, false))
    }

    /// Unload the plugin `id` names, not a later load of the same name.
    pub async fn unload_loaded(self: &Arc<Self>, id: &PluginId) -> Result<(), ManagerError> {
        // Another manager's token can match a load of this one
        if id.manager != self.id {
            return Err(ManagerError::PluginNotFound(id.name.clone()));
        }
        self.unload(&id.name, Some(id.token), false).await
    }

    /// Unloads the requested instance, skipping newly resident plugins during reload-all.
    pub(super) async fn unload(
        self: &Arc<Self>,
        name: &str,
        load: Option<u64>,
        keep_resident: bool,
    ) -> Result<(), ManagerError> {
        // Keep the record until teardown finishes so a replacement cannot claim the name.
        let (token, instance, context, loader, metadata, path) = loop {
            // Wait for this instance's on_load before releasing its library.
            match load {
                Some(token) => self.wait_for_load(name, token).await?,
                None => self.wait_for_initialization(name).await?,
            }

            let reload = keep_resident.then(|| self.reload_snapshot());
            let mut states = self.plugin_states.write().await;
            // A load can reserve the name between the wait and the lock
            if matches!(states.get(name), Some(PluginState::Loading)) {
                if load.is_some_and(|token| !self.holds_load(token)) {
                    return Err(ManagerError::PluginNotFound(name.to_string()));
                }
                continue;
            }
            let mut plugins = self
                .plugins
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // A new child may have made its owner resident during can_unload().
            if reload
                .as_ref()
                .is_some_and(|snapshot| !snapshot.is_current(&plugins))
            {
                continue;
            }
            // An inactive record is already unloaded, or another unload is releasing it
            let plugin = plugins
                .iter_mut()
                .find(|p| {
                    p.metadata.name == name
                        && p.is_active
                        && load.is_none_or(|token| p.token == token)
                })
                .ok_or_else(|| ManagerError::PluginNotFound(name.to_string()))?;
            if reload.is_some_and(|snapshot| snapshot.resident.contains(&plugin.token)) {
                return Ok(());
            }
            let context = plugin
                .context
                .clone()
                .ok_or_else(|| ManagerError::PluginNotFound(name.to_string()))?;
            plugin.is_active = false;
            plugin.unloading = true;
            states.remove(name);
            break (
                plugin.token,
                plugin.instance.take(),
                context,
                Arc::clone(&plugin.loader),
                plugin.metadata.clone(),
                plugin.path.clone(),
            );
        };

        // Nothing frees a claimed record but this unload, so it runs on even if the caller is
        // cancelled. The task-locals go along, the deadlock checks read them
        let manager = Arc::clone(self);
        let initializing = INITIALIZING_PLUGIN.try_with(Clone::clone).ok();
        let unloading = UNLOADING_PLUGINS.try_with(Clone::clone).unwrap_or_default();
        let release = UNLOADING_PLUGINS.scope(unloading, async move {
            manager
                .release_claimed(token, instance, context, loader, metadata, path)
                .await
        });
        let task = match initializing {
            Some(caller) => tokio::spawn(INITIALIZING_PLUGIN.scope(caller, release)),
            None => tokio::spawn(release),
        };
        task.await.map_err(|e| {
            ManagerError::LoaderError(LoaderError::RuntimeError(format!(
                "Unload task failed: {e}"
            )))
        })?
    }

    /// Rest of `unload` for the record it claimed.
    async fn release_claimed(
        self: &Arc<Self>,
        token: u64,
        instance: Option<Arc<dyn Plugin>>,
        context: Arc<Context>,
        loader: Arc<dyn PluginLoader>,
        metadata: PluginMetadata,
        path: PathBuf,
    ) -> Result<(), ManagerError> {
        let _unloading = UnloadGuard {
            manager: self,
            token,
        };

        let retired = self.retire_plugin(token, &context, instance.as_ref()).await;

        // Keep the inactive record to prevent a second load before restart.
        if !loader.can_unload() {
            self.retain_loader_owner(token);
            return Ok(());
        }

        let unloaded = self
            .release_library(token, retired, instance, context)
            .await;

        // Publish the final status before freeing the name so a replacement can overwrite it.
        let unloaded = unloaded.map_err(ManagerError::from);
        let status = match &unloaded {
            Ok(()) => PluginStatus::Unloaded,
            Err(e) if e.is_library_in_use() => PluginStatus::Unloaded,
            Err(e) => PluginStatus::Failed(e.to_string()),
        };
        self.mark_inactive(&path, Some(&metadata), status);
        // A retained library can outlive the plugin's name reservation.
        self.plugins
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|p| p.token != token);

        unloaded
    }

    // The record keeps the name while PendingLibrary guards the loader data.
    fn take_library(&self, token: u64) -> Option<PendingLibrary> {
        let mut plugins = self
            .plugins
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let plugin = plugins.iter_mut().find(|p| p.token == token)?;
        plugin.context = None;
        Some(PendingLibrary {
            loader: plugin.loader.clone(),
            data: Some(plugin.loader_data.take()?),
            artifact_hash: None,
        })
    }

    pub(super) async fn release_library(
        &self,
        token: u64,
        retired: RetiredPlugin,
        instance: Option<Arc<dyn Plugin>>,
        context: Arc<Context>,
    ) -> Result<(), LoaderError> {
        let Some(library) = self.take_library(token) else {
            return Ok(());
        };
        // A panicking destructor must not leave the plugin name reserved.
        let release = async move {
            let loader = &library.loader;
            if !loader.can_unload() {
                return Err(LoaderError::LibraryInUse);
            }
            let managed = loader.callbacks_own_code();
            if !managed && context.commands.has_published() {
                return Err(LoaderError::CommandsResident);
            }
            if retired.children_resident {
                return Err(LoaderError::LibraryInUse);
            }
            // Dropping the instance can release the last external reference to a service.
            let drained = tokio::time::timeout(HANDLER_DRAIN_TIMEOUT, async {
                if let Some(instance) = instance {
                    while Arc::strong_count(&instance) > 1 {
                        tokio::time::sleep(HANDLER_DRAIN_POLL).await;
                    }
                    drop(instance);
                }
                while retired.registrations.in_use() {
                    tokio::time::sleep(HANDLER_DRAIN_POLL).await;
                }
            })
            .await
            .is_ok();
            drop(retired.registrations);
            // Rejected commands may still be dropping arguments. Taking the last context
            // prevents a concurrent Weak upgrade before the library is released.
            if !drained || (!managed && Arc::try_unwrap(context).is_err()) {
                return Err(LoaderError::LibraryInUse);
            }
            let loader = loader.clone();
            let data = library.claim().ok_or(LoaderError::InvalidLoaderData)?;
            loader.unload(data).await
        };
        let result = AssertUnwindSafe(release)
            .catch_unwind()
            .await
            .unwrap_or_else(|_| {
                error!(token, "Plugin panicked while releasing its resources");
                Err(LoaderError::LibraryInUse)
            });
        if matches!(
            result,
            Err(LoaderError::CommandsResident | LoaderError::LibraryInUse)
        ) {
            self.retain_loader_owner(token);
        }
        result
    }

    // A retained child needs its loader's code even after the owner's unload hook returns.
    fn retain_loader_owner(&self, token: u64) {
        let mut plugins = self
            .plugins
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(owner) = plugins
            .iter()
            .find(|p| p.token == token)
            .and_then(|p| p.loader_owner)
            && let Some(plugin) = plugins.iter_mut().find(|p| p.token == owner)
        {
            plugin.retained_child = true;
        }
    }

    /// Cleans up a normal unload or failed initialization while the name remains reserved.
    pub(super) async fn retire_plugin(
        self: &Arc<Self>,
        token: u64,
        context: &Arc<Context>,
        instance: Option<&Arc<dyn Plugin>>,
    ) -> RetiredPlugin {
        let name = &context.get_metadata().name;
        // Close the owner before listing children so no new child can join this load.
        let displaced = context.close();
        let children_resident = !self.unload_children(token, name).await;
        let mut registrations = self.take_registrations(name).await;
        context.unregister_permissions();
        context.unregister_worldgen_overlays();

        if let Some(instance) = instance {
            let mut unloading = UNLOADING_PLUGINS.try_with(Clone::clone).unwrap_or_default();
            unloading.push((self.id, token));
            match UNLOADING_PLUGINS
                .scope(
                    unloading,
                    AssertUnwindSafe(async { instance.on_unload(context.clone()).await })
                        .catch_unwind(),
                )
                .await
            {
                Ok(Ok(())) => {}
                Ok(Err(e)) => warn!("Plugin {name} failed to unload cleanly: {e}"),
                Err(_) => error!("Plugin {name} panicked in on_unload"),
            }
            // The hook can still add registrations directly through the manager.
            registrations.extend(self.take_registrations(name).await);
        }
        // Permissions and overlays remain open until the hook returns.
        context.seal();
        context.unregister_permissions();
        context.unregister_worldgen_overlays();
        // Other plugins' commands may depend on the removed permissions.
        context.server.command_dispatcher.invalidate();
        if let Some(snapshot) = displaced {
            // Destructors may block on work stopped by on_unload. Release the snapshot
            // after the hook without making the next load wait for those destructors.
            let plugin = name.clone();
            context.server.spawn_task(async move {
                if let Err(error) = tokio::task::spawn_blocking(move || drop(snapshot)).await {
                    error!(%plugin, %error, "Failed to drop retired command snapshot");
                }
            });
        }

        RetiredPlugin {
            registrations,
            children_resident,
        }
    }

    /// Unloads the plugins loaded by this owner.
    /// Returns `false` if a child may still need the owner's library.
    async fn unload_children(self: &Arc<Self>, owner_token: u64, owner: &str) -> bool {
        let is_child = |plugin: &LoadedPlugin| plugin.loader_owner == Some(owner_token);
        let children: Vec<(String, u64)> = self
            .plugins
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|p| is_child(p))
            .map(|p| (p.metadata.name.clone(), p.token))
            .collect();
        let mut deferred = false;
        for (child, token) in children {
            // A replacement with the same name may belong to a different loader.
            match self.unload_boxed(&child, Some(token)).await {
                Ok(()) | Err(ManagerError::PluginNotFound(_)) => {}
                // The child's on_load is waiting for us. Defer its unload to break the cycle.
                Err(ManagerError::InitializationDeadlock(_)) => {
                    deferred = true;
                    let manager = Arc::clone(self);
                    let owner = owner.to_string();
                    tokio::spawn(async move {
                        match manager.unload_boxed(&child, Some(token)).await {
                            Ok(()) | Err(ManagerError::PluginNotFound(_)) => {}
                            Err(e) => warn!("Plugin {child} loaded by {owner}: {e}"),
                        }
                    });
                }
                Err(e) => warn!("Plugin {child} loaded by {owner}: {e}"),
            }
        }
        if deferred {
            return false;
        }

        // A concurrent child unload can still retain the owner. Bound the wait because
        // the child's hook may itself be waiting for this unload.
        let on_this_task = UNLOADING_PLUGINS.try_with(Clone::clone).unwrap_or_default();
        let busy = |p: &LoadedPlugin| p.unloading && is_child(p);
        let plugins = || {
            self.plugins
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        // Its on_unload is up the call stack, waiting can only time out
        if plugins()
            .iter()
            .any(|p| busy(p) && on_this_task.contains(&(self.id, p.token)))
        {
            return false;
        }
        tokio::time::timeout(HANDLER_DRAIN_TIMEOUT, async {
            loop {
                // Create the waiter before checking, so a notify in between is not missed
                let notified = self.state_notify.notified();
                {
                    let snapshot = plugins();
                    if !snapshot.iter().any(busy) {
                        return !snapshot
                            .iter()
                            .any(|p| p.token == owner_token && p.retained_child);
                    }
                }
                notified.await;
            }
        })
        .await
        .unwrap_or(false)
    }

    /// Takes a plugin's handlers, services and loaders off and returns them, and drops its
    /// client version registrations.
    pub(super) async fn take_registrations(&self, source: &str) -> Registrations {
        // Plain data, nothing to hold back for the library
        self.java_versions.unregister(source);
        self.bedrock_versions.unregister(source);
        let services = self.services.write().await.take_owned(source);
        let mut loaders = Vec::new();
        self.loaders.write().await.retain(|registered| {
            let keep = registered.owner.as_deref() != Some(source);
            if !keep {
                loaders.push(Arc::clone(&registered.loader));
            }
            keep
        });
        Registrations {
            handlers: self.unregister_handlers(source),
            services,
            loaders,
        }
    }
}
