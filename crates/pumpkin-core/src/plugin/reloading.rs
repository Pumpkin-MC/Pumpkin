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

/// Whether the directory scan finds the existing file `path`: it lies directly in the plugin
/// directory, however the path is spelled.
pub(super) fn in_plugin_dir(path: &Path) -> bool {
    // A bare file name has an empty parent, the working directory
    let parent = path
        .parent()
        .map(|parent| {
            if parent.as_os_str().is_empty() {
                Path::new(".")
            } else {
                parent
            }
        })
        .map(Path::canonicalize);
    let dir = Path::new(PLUGIN_DIR).canonicalize();
    matches!((parent, dir), (Some(Ok(parent)), Ok(dir)) if parent == dir)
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
            // TODO: report a file that declares another name now, it loads in place of `name`
            if let Err(err) = self.try_load_plugin(server, path).await {
                error!("Failed to restore plugin {name}: {err}");
            }
        }
    }

    /// Unload everything that can be unloaded, then rescan the plugin directory.
    ///
    /// Picks up files added since the last scan, which is what separates it from reloading
    /// plugins one by one. Plugins whose loader can't unload stay loaded, because the rescan
    /// would skip their retained records and leave them inactive until restart. Plugins loaded
    /// from a file outside the plugin directory are loaded again from that file.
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
        // The rescan only finds files directly in the plugin directory. One loaded from
        // elsewhere comes back on its own, unless its file is gone
        self.restore_after_rescan(server, &unloading, &unloaded, |path| {
            path.exists() && !in_plugin_dir(path)
        })
        .await;
        Ok(())
    }

    /// Loads the `unloaded` plugins of `order` the rescan could not: those whose file it `missed`,
    /// and those it refused because they depend on one of these.
    pub(super) async fn restore_after_rescan(
        self: &Arc<Self>,
        server: &Arc<Server>,
        order: &[(String, PathBuf)],
        unloaded: &HashSet<String>,
        missed: impl Fn(&Path) -> bool,
    ) {
        let mut again = HashSet::new();
        // Dependencies first, so a dependent sees that its dependency is in `again`
        for (name, path) in order.iter().rev() {
            if unloaded.contains(name)
                && !self.is_plugin_loaded(name)
                && (missed(path) || self.inactive_depends_on(path, &again))
            {
                again.insert(name.clone());
            }
        }
        self.restore_plugins(server, order, &again).await;
    }

    /// Whether the plugin last seen in the file `path`, not running now, depends on one of `names`.
    fn inactive_depends_on(&self, path: &Path, names: &HashSet<String>) -> bool {
        self.inactive
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(path)
            .and_then(|entry| entry.metadata.as_ref())
            .is_some_and(|metadata| metadata.dependencies.iter().any(|dep| names.contains(dep)))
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
        // We need to find if this plugin is already loaded to unload it first
        let plugin_name = {
            let plugins = self
                .plugins
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // The watcher spells the path as the directory scan does
            plugins
                .iter()
                .find(|p| p.path == path)
                .map(|p| p.metadata.name.clone())
        };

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
        match self.start_loading_plugin(server, path, None).await {
            Err(e) => error!("Failed to hot-reload plugin {:?}: {}", path, e),
            Ok((_, task)) if !children.is_empty() => {
                if !matches!(task.await, Ok(Ok(()))) {
                    return;
                }
                // Logged there, nobody to report to
                self.restore_children(server, children).await;
            }
            Ok(_) => {}
        }
    }

    /// Loads `children` from `loaded_through` again once their owner is back. Returns the ones
    /// that did not come back, with why.
    pub async fn restore_children(
        self: &Arc<Self>,
        server: &Arc<Server>,
        children: Vec<(String, PathBuf)>,
    ) -> Vec<(String, ManagerError)> {
        let mut failed = Vec::new();
        // Owners come first, but a child may depend on one found after it. Those go
        // again for as long as a pass still loads something
        let mut pending = children;
        loop {
            let mut loaded = false;
            let mut blocked = Vec::new();
            for (child, child_path) in pending {
                // TODO: wait for one still initializing, it can fail after this
                if self.is_plugin_loaded(&child) {
                    continue;
                }
                match self.try_load_named(server, &child_path, &child).await {
                    Ok(_) => loaded = true,
                    Err(e @ ManagerError::DependencyError(_)) => {
                        blocked.push((child, child_path, e));
                    }
                    Err(e) => {
                        error!("Failed to reload plugin {child} after its loader's owner: {e}");
                        failed.push((child, e));
                    }
                }
            }
            if !loaded || blocked.is_empty() {
                for (child, _, e) in blocked {
                    error!("Failed to reload plugin {child} after its loader's owner: {e}");
                    failed.push((child, e));
                }
                return failed;
            }
            pending = blocked
                .into_iter()
                .map(|(child, child_path, _)| (child, child_path))
                .collect();
        }
    }

    /// Whether `name` has to stay loaded: its loader can't unload it, or a plugin loaded through
    /// its loaders, however deep, can't be unloaded. See `resident_among`.
    pub async fn is_resident(&self, name: &str) -> bool {
        self.resident_plugins().await.contains(name)
    }

    /// Active plugins loaded through `owner`'s loaders, or through theirs, owners first.
    pub async fn loaded_through(&self, owner: &str) -> Vec<(String, PathBuf)> {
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
    // TODO: wait for running hot reloads, shutdown's unload can miss a plugin one loads after it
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
