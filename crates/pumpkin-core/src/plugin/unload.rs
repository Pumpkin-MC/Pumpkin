use std::{
    any::Any,
    collections::{HashMap, HashSet},
    panic::AssertUnwindSafe,
    path::PathBuf,
    sync::Arc,
};

use futures::FutureExt;
use tracing::{error, warn};

use super::{
    BoxFuture, Context, DynEventHandler, HANDLER_DRAIN_POLL, HANDLER_DRAIN_TIMEOUT,
    INITIALIZING_PLUGIN, LoadedPlugin, ManagerError, Payload, Plugin, PluginId, PluginManager,
    PluginMetadata, PluginState, PluginStatus, RegisteredLoader, TICKING_LOADER, UNLOADING_PLUGINS,
    keep_library,
    loader::{LoaderError, PluginLoader},
};

/// Handlers, services and loaders taken off a plugin. Their code lives in its library.
pub(super) struct Registrations {
    pub(super) handlers: Vec<Arc<dyn DynEventHandler>>,
    pub(super) services: Vec<Arc<dyn Payload>>,
    pub(super) loaders: Vec<Arc<RegisteredLoader>>,
}

impl Registrations {
    /// Any count above ours: a running event, a service holder, or a plugin from that loader.
    // TODO: a `Weak` upgraded between this check and the drop outlives the library. Requiring
    // no `Weak` instead would keep every plugin that holds one to its own service resident
    pub(super) fn in_use(&self) -> bool {
        self.handlers.iter().any(|h| Arc::strong_count(h) > 1)
            || self.services.iter().any(|s| Arc::strong_count(s) > 1)
            || self.loaders.iter().any(|registration| {
                Arc::strong_count(registration) > 1 || Arc::strong_count(&registration.loader) > 1
            })
    }

    fn ticking_here(&self) -> bool {
        TICKING_LOADER
            .try_with(|current| {
                self.loaders.iter().any(|registration| {
                    std::ptr::eq(current.as_ptr(), Arc::as_ptr(registration))
                        && Arc::strong_count(registration) > 1
                })
            })
            .unwrap_or(false)
    }

    pub(super) fn extend(&mut self, other: Self) {
        self.handlers.extend(other.handlers);
        self.services.extend(other.services);
        self.loaders.extend(other.loaders);
    }
}

/// Hands a plugin's library back to its loader once nothing runs its handlers, holds its
/// services, or holds its instance.
///
/// `commands`: its commands stay in the command tree, the library is kept right away.
/// `children_unloading`: plugins from its loaders still run, the library is kept right away.
/// A loader without `can_unload` keeps it right away too, without an error.
///
/// Anything still running or held after `HANDLER_DRAIN_TIMEOUT` keeps the library
/// loaded for good, releasing it would pull the code out from under that call. That is
/// `LibraryInUse`.
pub(super) async fn release_library(
    name: &str,
    registrations: Registrations,
    instance: Option<Arc<dyn Plugin>>,
    loader: &Arc<dyn PluginLoader>,
    loader_data: Box<dyn Any + Send + Sync>,
    commands: bool,
    children_unloading: bool,
) -> Result<(), LoaderError> {
    // Loader keeps the library: untracked plugin work can still run its code. That may run
    // the loader's code too, so the loader stays held, as in `discard_loaded`
    if !loader.can_unload() {
        drop(registrations);
        drop(instance);
        keep_library(loader, loader_data);
        return Ok(());
    }
    // Tree never drops nodes: executors and argument types run its code
    // TODO: remove a plugin's nodes from the command tree after reload
    if commands {
        drop(registrations);
        drop(instance);
        warn!("Plugin {name} registered commands, keeping its library loaded");
        keep_library(loader, loader_data);
        return Err(LoaderError::CommandsResident);
    }
    // Waiting for the current loader tick here would deadlock.
    let ticking_here = registrations.ticking_here();
    if children_unloading || ticking_here {
        drop(registrations);
        drop(instance);
        if ticking_here {
            warn!(
                "Plugin {name} requested unload from its loader tick, keeping its library loaded"
            );
        } else {
            warn!("Plugins loaded by {name} are still unloading, keeping its library loaded");
        }
        keep_library(loader, loader_data);
        return Err(LoaderError::LibraryInUse);
    }
    // Each handler is wrapped once per registration, so any count above ours is a running event.
    // The same goes for the instance, which `send_message` holds across `on_ipc_message`
    let drained = tokio::time::timeout(HANDLER_DRAIN_TIMEOUT, async {
        while registrations.in_use()
            || instance
                .as_ref()
                .is_some_and(|instance| Arc::strong_count(instance) > 1)
        {
            tokio::time::sleep(HANDLER_DRAIN_POLL).await;
        }
    })
    .await
    .is_ok();
    // Their code lives in the library, so they go first
    drop(registrations);
    drop(instance);
    if drained {
        loader.unload(loader_data).await
    } else {
        warn!(
            "Plugin {name} still has event handlers, services or IPC calls in use, keeping its library loaded"
        );
        keep_library(loader, loader_data);
        Err(LoaderError::LibraryInUse)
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

    /// Loaders registered by a plugin, with that plugin's name
    pub(super) async fn owned_loaders(&self) -> Vec<(String, Arc<dyn PluginLoader>)> {
        self.loaders
            .read()
            .await
            .iter()
            .filter_map(|registered| {
                let owner = registered.owner.clone()?;
                Some((owner, Arc::clone(&registered.loader)))
            })
            .collect()
    }

    /// The active plugins a reload-all must leave running: those whose loader can't unload, and
    /// the owners of their loaders, however deep. Unloading an owner unloads its children, and
    /// a rescan skips a child that cannot be unloaded.
    pub(super) fn resident_among(
        plugins: &[LoadedPlugin],
        owned: &[(String, Arc<dyn PluginLoader>)],
    ) -> HashSet<String> {
        let mut resident: HashSet<String> = plugins
            .iter()
            .filter(|p| p.is_active && !p.loader.can_unload())
            .map(|p| p.metadata.name.clone())
            .collect();
        loop {
            let before = resident.len();
            for (owner, loader) in owned {
                let keeps_child = plugins.iter().any(|p| {
                    p.is_active
                        && Arc::ptr_eq(&p.loader, loader)
                        && resident.contains(&p.metadata.name)
                });
                if keeps_child {
                    resident.insert(owner.clone());
                }
            }
            if resident.len() == before {
                return resident;
            }
        }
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

    /// `load`: only that load of `name`.
    /// `keep_resident`: does nothing if the plugin turned resident, see `resident_among`.
    pub(super) async fn unload(
        self: &Arc<Self>,
        name: &str,
        load: Option<u64>,
        keep_resident: bool,
    ) -> Result<(), ManagerError> {
        // The record is claimed, not removed: it keeps the name until the release attempt, so a
        // load of the same plugin is refused instead of running next to the old copy. State goes in
        // the same section, or a load reserving the name would lose its Loading state to this unload
        let (token, instance, context, loader, metadata, path) = loop {
            // on_load runs inside the library, so it must finish before the library is released.
            // With `load`, only that load's: a later one of the name is not waited on
            match load {
                Some(token) => self.wait_for_load(name, token).await?,
                None => self.wait_for_initialization(name).await?,
            }

            let owned = if keep_resident {
                self.owned_loaders().await
            } else {
                Vec::new()
            };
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
            // A child admitted after the caller's snapshot: its owner's unload would leave it
            // inactive. Checked in the section that claims, which also admits children
            if keep_resident && Self::resident_among(&plugins, &owned).contains(name) {
                return Ok(());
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
            plugin.is_active = false;
            plugin.unloading = true;
            states.remove(name);
            break (
                plugin.token,
                plugin.instance.take(),
                Arc::clone(&plugin.context),
                Arc::clone(&plugin.loader),
                plugin.metadata.clone(),
                plugin.path.clone(),
            );
        };

        // Nothing frees a claimed record but this unload, so it runs on even if the caller is
        // cancelled. The task-locals go along, the deadlock checks read them
        let manager = Arc::clone(self);
        let name = name.to_string();
        let initializing = INITIALIZING_PLUGIN.try_with(Clone::clone).ok();
        let unloading = UNLOADING_PLUGINS.try_with(Clone::clone).unwrap_or_default();
        let server = context.server.clone();
        let release = UNLOADING_PLUGINS.scope(unloading, async move {
            manager
                .release_claimed(&name, token, instance, context, loader, metadata, path)
                .await
        });
        let ticking = TICKING_LOADER.try_with(Clone::clone).unwrap_or_default();
        let release = TICKING_LOADER.scope(ticking, release);
        let task = match initializing {
            Some(caller) => server.spawn_task(INITIALIZING_PLUGIN.scope(caller, release)),
            None => server.spawn_task(release),
        };
        task.await.map_err(|e| {
            ManagerError::LoaderError(LoaderError::RuntimeError(format!(
                "Unload task failed: {e}"
            )))
        })?
    }

    /// Rest of `unload` for the record it claimed.
    #[expect(clippy::too_many_arguments, reason = "the parts of the claimed record")]
    pub(super) async fn release_claimed(
        self: &Arc<Self>,
        name: &str,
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

        // Closed first: the owner can't add a loader the children snapshot misses
        context.close();
        let children_unloading = !self.unload_children(name).await;
        let owner = self.loader_owner(&loader).await;
        let mut registrations = self.take_registrations(name).await;
        context.unregister_commands();
        context.unregister_permissions();
        context.unregister_worldgen_overlays();

        if let Some(instance) = &instance {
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
            // on_unload can register again, that must not outlive the library
            registrations.extend(self.take_registrations(name).await);
        }
        // Last sweep: the plugin's own tasks can't register past it
        context.seal();
        context.unregister_commands();
        context.unregister_permissions();
        context.unregister_worldgen_overlays();
        self.pin_owner(&context, owner.as_deref());

        // The loader keeps the library, so the record stays as an inactive copy until restart
        if !loader.can_unload() {
            return Ok(());
        }

        let loader_data = self
            .plugins
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter_mut()
            .find(|p| p.token == token)
            .and_then(|p| p.loader_data.take());
        let unloaded = match loader_data {
            Some(data) => {
                let commands = context.has_commands();
                release_library(
                    name,
                    registrations,
                    instance,
                    &loader,
                    data,
                    commands,
                    children_unloading,
                )
                .await
            }
            None => Ok(()),
        };

        // Listed before the record goes, so a load that reserves the name next replaces the entry
        // instead of having it written over its own
        let status = match &unloaded {
            Ok(()) => PluginStatus::Unloaded,
            Err(e) => PluginStatus::Failed(e.to_string()),
        };
        self.mark_inactive(&path, Some(&metadata), status);
        // Also on `LibraryInUse`: the leaked library stays mapped, a new load may start
        self.plugins
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|p| p.token != token);

        unloaded.map_err(ManagerError::from)
    }

    /// The plugin that registered `loader`, if a plugin did.
    pub(super) async fn loader_owner(&self, loader: &Arc<dyn PluginLoader>) -> Option<String> {
        self.loaders
            .read()
            .await
            .iter()
            .find(|registered| Arc::ptr_eq(&registered.loader, loader))
            .and_then(|registered| registered.owner.clone())
    }

    /// Commands of a plugin from another plugin's loader run that plugin's code too.
    /// Called after `on_unload`, which can still register commands.
    pub(super) fn pin_owner(&self, context: &Context, owner: Option<&str>) {
        let Some(owner) = owner.filter(|_| context.has_commands()) else {
            return;
        };
        let plugins = self
            .plugins
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for plugin in plugins.iter().filter(|p| p.metadata.name == owner) {
            plugin.context.mark_commands();
        }
    }

    /// Unloads what `owner`'s loaders loaded: it can't run without them.
    ///
    /// `false`: a child is still unloading, so `owner`'s library must stay loaded.
    pub(super) async fn unload_children(self: &Arc<Self>, owner: &str) -> bool {
        let owned: Vec<Arc<dyn PluginLoader>> = self
            .loaders
            .read()
            .await
            .iter()
            .filter(|registered| registered.owner.as_deref() == Some(owner))
            .map(|registered| Arc::clone(&registered.loader))
            .collect();
        if owned.is_empty() {
            return true;
        }
        let children: Vec<(String, u64)> = self
            .plugins
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|p| owned.iter().any(|loader| Arc::ptr_eq(loader, &p.loader)))
            .map(|p| (p.metadata.name.clone(), p.token))
            .collect();
        let mut deferred = false;
        for (child, token) in children {
            // By token: a replacement of the same name is not this child
            match self.unload_boxed(&child, Some(token)).await {
                Ok(()) | Err(ManagerError::PluginNotFound(_)) => {}
                // Its on_load waits on the caller: unloaded once that is done, off this task so
                // the wait is not a cycle. Its code still runs, so the library stays
                Err(ManagerError::InitializationDeadlock(_)) => {
                    deferred = true;
                    let manager = Arc::clone(self);
                    let owner = owner.to_string();
                    tokio::spawn(async move {
                        // Waits for that load's on_load first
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

        // A child another unload claimed can still register in its on_unload, so the owner's
        // state is only final once it is done. Its on_unload may itself wait on this unload,
        // directly or through a spawned task, so the wait is bounded
        let on_this_task = UNLOADING_PLUGINS.try_with(Clone::clone).unwrap_or_default();
        let busy = |p: &LoadedPlugin| {
            p.unloading && owned.iter().any(|loader| Arc::ptr_eq(loader, &p.loader))
        };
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
                if !plugins().iter().any(busy) {
                    return;
                }
                notified.await;
            }
        })
        .await
        .is_ok()
    }

    /// Takes a plugin's handlers, services and loaders off and returns them, and drops its
    /// client version registrations.
    pub(super) async fn take_registrations(&self, source: &str) -> Registrations {
        // Plain data, nothing to hold back for the library
        self.java_versions.unregister(source);
        self.bedrock_versions.unregister(source);
        let services = self.services.write().await.take_owned(source);
        let loaders = self.loaders.write().await.take_owned(source);
        Registrations {
            handlers: self.unregister_handlers(source),
            services,
            loaders,
        }
    }
}
