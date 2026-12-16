//! Plugin loaders that components register, and the plugins they load.
//!
//! A loaded plugin is a `plugin` resource of its loader's component and runs in that component's
//! store, so it shares the loader plugin's permissions and WASI setup.

use std::any::Any;
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Weak};

use pumpkin_core::plugin::loader::{
    LoaderError, PluginLoadFuture, PluginLoader, PluginUnloadFuture,
};
use pumpkin_core::plugin::{Context, Plugin as CorePlugin, PluginFuture};

use crate::PluginInstance;
use crate::bindings::exports::pumpkin::plugin::plugin_loader::LoaderError as WitLoaderError;
use crate::plugin::WasmPlugin;
use crate::runtime::guest_exports;

/// The `plugin-loader` export of a component, under the id it registered the loader with.
pub struct ComponentLoader {
    plugin: Weak<WasmPlugin>,
    loader: u32,
}

impl ComponentLoader {
    #[must_use]
    pub const fn new(plugin: Weak<WasmPlugin>, loader: u32) -> Self {
        Self { plugin, loader }
    }

    fn plugin(&self) -> Result<Arc<WasmPlugin>, LoaderError> {
        self.plugin
            .upgrade()
            .ok_or_else(|| LoaderError::RuntimeError("The loader's plugin is unloaded".into()))
    }

    /// Runs a synchronous loader query on the component's store. The [`PluginLoader`] methods
    /// that ask these are synchronous, so the worker blocks until the store answers.
    fn block_on<R>(&self, query: impl Future<Output = wasmtime::Result<R>>) -> Option<R> {
        let result =
            tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(query));
        result
            .inspect_err(|error| tracing::error!("Plugin loader {} failed: {error}", self.loader))
            .ok()
    }
}

fn loader_error(error: WitLoaderError) -> LoaderError {
    match error {
        WitLoaderError::UnsupportedFile => {
            LoaderError::RuntimeError("The loader does not load this file".into())
        }
        WitLoaderError::Io(message) => {
            LoaderError::RuntimeError(format!("Could not read the plugin file: {message}"))
        }
        WitLoaderError::InvalidPlugin(message) | WitLoaderError::Other(message) => {
            LoaderError::RuntimeError(message)
        }
    }
}

/// What a loaded plugin's loader needs back to unload it.
struct LoadedPlugin {
    instance: PluginInstance,
}

impl PluginLoader for ComponentLoader {
    fn load<'a>(&'a self, path: &'a Path) -> PluginLoadFuture<'a> {
        Box::pin(async move {
            let parent = self.plugin()?;
            let loader = self.loader;
            let path = path.to_string_lossy().into_owned();
            let plugin_instance = Arc::clone(&parent.plugin_instance);
            let (instance, metadata) = parent
                .store
                .call_guest(move |mut guest| {
                    Box::pin(async move {
                        let plugin = guest_exports::<crate::Plugin>(&plugin_instance)?;
                        let instance =
                            match plugin.call_loader_load(&mut guest, loader, path).await? {
                                Ok(instance) => instance,
                                Err(error) => return Ok(Err(loader_error(error))),
                            };
                        let metadata = plugin.call_get_metadata(&mut guest, Some(instance)).await?;
                        Ok(Ok((instance, metadata)))
                    })
                })
                .await
                .map_err(|error| LoaderError::RuntimeError(error.to_string()))??;
            let plugin = Arc::new(ChildPlugin { parent, instance }) as Arc<dyn CorePlugin>;
            Ok((
                plugin,
                metadata,
                Box::new(LoadedPlugin { instance }) as Box<dyn Any + Send + Sync>,
            ))
        })
    }

    fn can_load(&self, path: &Path) -> bool {
        let Ok(parent) = self.plugin() else {
            return false;
        };
        let loader = self.loader;
        let path = path.to_string_lossy().into_owned();
        let plugin_instance = Arc::clone(&parent.plugin_instance);
        self.block_on(parent.store.call_guest(move |mut guest| {
            Box::pin(async move {
                guest_exports::<crate::Plugin>(&plugin_instance)?
                    .call_loader_can_load(&mut guest, loader, path)
                    .await
            })
        }))
        .unwrap_or(false)
    }

    fn unload(&self, data: Box<dyn Any + Send + Sync>) -> PluginUnloadFuture<'_> {
        Box::pin(async move {
            let instance = data
                .downcast::<LoadedPlugin>()
                .map_err(|_| LoaderError::InvalidLoaderData)?
                .instance;
            let parent = self.plugin()?;
            let loader = self.loader;
            let plugin_instance = Arc::clone(&parent.plugin_instance);
            parent
                .store
                .call_guest(move |mut guest| {
                    Box::pin(async move {
                        let plugin = guest_exports::<crate::Plugin>(&plugin_instance)?;
                        let result = plugin
                            .call_loader_unload(&mut guest, loader, instance)
                            .await;
                        plugin.drop_instance(&mut guest, instance).await?;
                        result
                    })
                })
                .await
                .map_err(|error| LoaderError::RuntimeError(error.to_string()))?
                .map_err(loader_error)
        })
    }

    fn can_unload(&self) -> bool {
        let Ok(parent) = self.plugin() else {
            return false;
        };
        let loader = self.loader;
        let plugin_instance = Arc::clone(&parent.plugin_instance);
        self.block_on(parent.store.call_guest(move |mut guest| {
            Box::pin(async move {
                guest_exports::<crate::Plugin>(&plugin_instance)?
                    .call_loader_can_unload(&mut guest, loader)
                    .await
            })
        }))
        .unwrap_or(false)
    }
}

/// A plugin a component's loader loaded.
struct ChildPlugin {
    parent: Arc<WasmPlugin>,
    instance: PluginInstance,
}

impl CorePlugin for ChildPlugin {
    fn on_load(&self, context: Arc<Context>) -> PluginFuture<'_, Result<(), String>> {
        Box::pin(async move {
            crate::runtime::on_load_child(&self.parent, self.instance, context)
                .await
                .map_err(|error| error.to_string())
                .flatten()
        })
    }

    fn on_unload(&self, context: Arc<Context>) -> PluginFuture<'_, Result<(), String>> {
        Box::pin(async move {
            crate::runtime::on_unload_child(&self.parent, self.instance, context)
                .await
                .map_err(|error| error.to_string())
                .flatten()
        })
    }

    fn on_ipc_message(
        &self,
        sender: &str,
        message: &[u8],
    ) -> PluginFuture<'_, Result<Vec<u8>, String>> {
        let (sender, message) = (sender.to_owned(), message.to_owned());
        Box::pin(async move {
            crate::runtime::handle_ipc_message(&self.parent, Some(self.instance), &sender, &message)
                .await
                .map_err(|error| error.to_string())
                .flatten()
        })
    }
}
