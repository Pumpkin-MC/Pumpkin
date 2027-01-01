use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use notify::{EventKind, RecursiveMode, Watcher, event::ModifyKind};
use tracing::{debug, error, info, warn};

use super::{ManagerError, PLUGIN_DIR, PluginManager, loader::LoaderError};
use crate::server::Server;

/// Plugin files a watcher event wrote, spelled as the directory scan spells them. The watcher
/// reports absolute paths, and a record from the startup scan would not match one.
pub(super) fn changed_plugin_files(event: &notify::Event) -> Vec<PathBuf> {
    // Windows reports a write as `ModifyKind::Any`
    if !matches!(
        event.kind,
        EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Any) | EventKind::Create(_)
    ) {
        return Vec::new();
    }
    event
        .paths
        .iter()
        .filter(|path| path.extension().is_some_and(|ext| ext == "wasm"))
        // The watch is not recursive, so every file is directly in the plugin directory
        .filter_map(|path| path.file_name())
        .map(|name| Path::new(PLUGIN_DIR).join(name))
        .collect()
}

impl PluginManager {
    /// Loads the `unloaded` plugins of `order` again, dependencies first. One that is loaded
    /// already is left alone.
    pub(super) async fn restore_plugins(
        self: &Arc<Self>,
        server: &Arc<Server>,
        order: &[(String, PathBuf)],
        unloaded: &HashSet<String>,
    ) {
        for (name, path) in order.iter().rev() {
            if !unloaded.contains(name) || self.is_plugin_loaded(name) {
                continue;
            }
            if let Err(err) = self.try_load_plugin(server, path).await {
                error!("Failed to restore plugin {name}: {err}");
            }
        }
    }

    /// Unload everything that can be unloaded, then rescan the plugin directory.
    ///
    /// Picks up files added since the last scan, which is what separates it from reloading
    /// plugins one by one. Plugins whose loader can't unload stay loaded, because the rescan
    /// would skip their retained records and leave them inactive until restart.
    pub async fn reload_all_plugins(
        self: &Arc<Self>,
        server: &Arc<Server>,
    ) -> Result<(), ManagerError> {
        if !server.advanced_config.plugins.enabled {
            return Err(ManagerError::LoaderError(LoaderError::RuntimeError(
                "Plugin system is disabled in configuration".to_string(),
            )));
        }

        let resident = self.resident_plugins().await;
        let unloading = self.unload_order(|p| !resident.contains(&p.metadata.name));
        let names: HashSet<&String> = unloading.iter().map(|(name, _)| name).collect();
        let (unloaded, result) = self
            .unload_active_plugins(true, |p| p.is_active && names.contains(&p.metadata.name))
            .await;
        if let Err(e) = result {
            // No rescan over a failed teardown, but the plugins that did go offline come back.
            // The failed one is not loaded again next to what it left behind
            self.restore_plugins(server, &unloading, &unloaded).await;
            return Err(e);
        }
        self.prune_missing_files().await;
        if let Err(e) = self.load_plugins(server).await {
            // The rescan failed as a whole, so bring back what was running before it
            self.restore_plugins(server, &unloading, &unloaded).await;
            return Err(e);
        }
        Ok(())
    }

    pub(super) async fn resident_plugins(&self) -> HashSet<String> {
        let owned = self.owned_loaders().await;
        let plugins = self
            .plugins
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::resident_among(&plugins, &owned)
    }

    /// Forget plugin files that are gone from disk, so a rescan stops listing them.
    pub(super) async fn prune_missing_files(&self) {
        self.inactive
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|path, _| path.exists());
        self.unloaded_files
            .write()
            .await
            .retain(|path| path.exists());
    }

    /// Start watching the plugins directory for changes
    pub async fn start_watcher(self: &Arc<Self>, server: &Arc<Server>) -> Result<(), ManagerError> {
        // Held until the task is stored, so two starts cannot both spawn a watcher
        let mut task_slot = self.hot_reload_task.write().await;
        if task_slot.is_some() {
            return Ok(());
        }

        let (tx, mut rx) = tokio::sync::mpsc::channel(100);
        let mut watcher = notify::recommended_watcher(move |res| {
            if let Ok(event) = res {
                let _ = tx.blocking_send(event);
            }
        })
        .map_err(|e| ManagerError::IoError(std::io::Error::other(e)))?;

        let plugin_dir = Path::new(PLUGIN_DIR);
        if !plugin_dir.exists() {
            std::fs::create_dir_all(plugin_dir)?;
        }

        watcher
            .watch(plugin_dir, RecursiveMode::NonRecursive)
            .map_err(|e| ManagerError::IoError(std::io::Error::other(e)))?;

        let manager = self.clone();
        let server_clone = Arc::clone(server);
        let task = server.spawn_task(async move {
            // Keep watcher alive by moving it into the task
            let _watcher = watcher;

            while let Some(event) = rx.recv().await {
                if !manager
                    .hot_reload_enabled
                    .load(std::sync::atomic::Ordering::Relaxed)
                {
                    continue;
                }

                let mut changed = changed_plugin_files(&event);
                if changed.is_empty() {
                    continue;
                }
                // Give it a small delay to ensure file is completely written. One write comes
                // as several events, the ones queued meanwhile reload the file only once
                tokio::time::sleep(Duration::from_millis(100)).await;
                while let Ok(event) = rx.try_recv() {
                    for path in changed_plugin_files(&event) {
                        if !changed.contains(&path) {
                            changed.push(path);
                        }
                    }
                }

                for path in changed {
                    debug!("Detected change in plugin: {:?}", path);
                    // Its own task: stopping the watcher must not cut an unload or
                    // load off halfway
                    let manager = Arc::clone(&manager);
                    let server = Arc::clone(&server_clone);
                    let reload = server_clone.spawn_task(async move {
                        manager.hot_reload(&server, &path).await;
                    });
                    // TODO: a reload waiting on an on_load that never returns holds up every later
                    // change. Other files should reload meanwhile
                    reload.await.ok();
                }
            }
        });

        *task_slot = Some(task);
        drop(task_slot);
        self.set_hot_reload_enabled(true);
        Ok(())
    }

    /// Replace the plugin loaded from `path` with the file's current contents.
    pub(super) async fn hot_reload(self: &Arc<Self>, server: &Arc<Server>, path: &Path) {
        // We need to find if this plugin is already loaded to unload it first. The watcher
        // spells the path as the directory scan does
        let plugin_name = self.loaded_from(path).map(|(name, _)| name);

        // Its unload takes them along, the new copy's loaders bring them back
        let children = match &plugin_name {
            Some(name) => self.loaded_through(name).await,
            None => Vec::new(),
        };

        let unload_failed = if let Some(name) = plugin_name {
            info!("Hot-reloading plugin: {}", name);
            match self.unload_plugin(&name).await {
                Ok(()) => false,
                Err(e) if e.is_library_in_use() => {
                    warn!("Plugin {name}: {e}");
                    false
                }
                Err(e) => {
                    error!("Failed to unload plugin {name} for hot-reload, not reloading: {e}");
                    true
                }
            }
        } else {
            false
        };

        // Skip the reload when unload failed
        // the loader may still hold the old resources, loading would create
        // a duplicate instead of a replacement.
        if unload_failed {
            return;
        }
        match self.start_loading_plugin(server, path).await {
            Err(e) => error!("Failed to hot-reload plugin {:?}: {}", path, e),
            Ok((_, task)) if !children.is_empty() => {
                if !matches!(task.await, Ok(Ok(()))) {
                    return;
                }
                self.reload_children(server, children).await;
            }
            Ok(_) => {}
        }
    }

    /// Loads `children`, name and file, again after their loader's owner was reloaded.
    async fn reload_children(
        self: &Arc<Self>,
        server: &Arc<Server>,
        children: Vec<(String, PathBuf)>,
    ) {
        // Owners come first, but a child may depend on one found after it. Those go again for
        // as long as a pass still loads something
        let mut pending = children;
        // Files the new loader's retry of waiting files took first
        let mut taken = Vec::new();
        loop {
            let mut loaded = false;
            let mut blocked = Vec::new();
            // By file: the new one may declare another name
            for (child, path) in pending {
                if self.is_path_resident(&path) {
                    taken.push(path);
                    continue;
                }
                match self.try_load_plugin(server, &path).await {
                    Ok(_) => loaded = true,
                    // Without a loader too: the child that brings it may still be loading
                    Err(
                        e @ (ManagerError::DependencyError(_) | ManagerError::PluginNotFound(_)),
                    ) => blocked.push((child, path, e)),
                    Err(_) if self.is_path_resident(&path) => taken.push(path),
                    Err(e) => {
                        error!("Failed to reload plugin {child} after its loader's owner: {e}");
                    }
                }
            }
            // Once no pass loads anything. TODO: share the retry's loads by file. One without a
            // record is missed here, and a child that hangs holds up those unblocked meanwhile
            if !loaded || blocked.is_empty() {
                // Those blocked too, the retry may have taken them after their check
                for path in taken.iter().chain(blocked.iter().map(|(_, path, _)| path)) {
                    if let Some((name, _)) = self.loaded_from(path) {
                        self.wait_for_initialization(&name).await.ok();
                    }
                }
                let is_active =
                    |path: &Path| self.loaded_from(path).is_some_and(|(_, active)| active);
                loaded |= taken.iter().any(|path| is_active(path));
                taken.clear();
                let checked = blocked.len();
                blocked.retain(|(_, path, _)| !is_active(path));
                loaded |= blocked.len() < checked;
                if !loaded || blocked.is_empty() {
                    for (child, _, e) in blocked {
                        error!("Failed to reload plugin {child} after its loader's owner: {e}");
                    }
                    return;
                }
            }
            pending = blocked
                .into_iter()
                .map(|(child, path, _)| (child, path))
                .collect();
        }
    }

    /// Name of the plugin loaded from `path` and whether it is active.
    fn loaded_from(&self, path: &Path) -> Option<(String, bool)> {
        let plugins = self
            .plugins
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        plugins
            .iter()
            .find(|p| p.path == path)
            .map(|p| (p.metadata.name.clone(), p.is_active))
    }

    /// Active plugins loaded through `owner`'s loaders, or through theirs, owners first.
    pub(super) async fn loaded_through(&self, owner: &str) -> Vec<(String, PathBuf)> {
        let loaders = self.owned_loaders().await;
        let plugins = self
            .plugins
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut owners = vec![owner.to_string()];
        let mut found = Vec::new();
        let mut next = 0;
        while let Some(current) = owners.get(next).cloned() {
            next += 1;
            for (_, loader) in loaders.iter().filter(|(name, _)| *name == current) {
                for plugin in plugins
                    .iter()
                    .filter(|p| p.is_active && Arc::ptr_eq(&p.loader, loader))
                {
                    if !owners.contains(&plugin.metadata.name) {
                        owners.push(plugin.metadata.name.clone());
                        found.push((plugin.metadata.name.clone(), plugin.path.clone()));
                    }
                }
            }
        }
        found
    }

    /// Stop watching the plugins directory for changes
    pub async fn stop_watcher(&self) {
        let mut task_lock = self.hot_reload_task.write().await;
        if let Some(handle) = task_lock.take() {
            handle.abort();
        }
        self.set_hot_reload_enabled(false);
    }

    pub fn set_hot_reload_enabled(&self, enabled: bool) {
        self.hot_reload_enabled
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn is_hot_reload_enabled(&self) -> bool {
        self.hot_reload_enabled
            .load(std::sync::atomic::Ordering::Relaxed)
    }
}
