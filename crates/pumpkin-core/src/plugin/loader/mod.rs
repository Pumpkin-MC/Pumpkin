use crate::{
    plugin::{PluginMetadata, api::Plugin, cache::calculate_hash_for_bytes},
    server::Server,
};
use std::{any::Any, path::Path, pin::Pin, sync::Arc};
use thiserror::Error;

pub mod native;

pub type PluginLoadFuture<'a> = Pin<
    Box<
        dyn Future<
                Output = Result<
                    (Arc<dyn Plugin>, PluginMetadata, Box<dyn Any + Send + Sync>),
                    LoaderError,
                >,
            > + Send
            + 'a,
    >,
>;

pub type PluginUnloadFuture<'a> =
    Pin<Box<dyn Future<Output = Result<(), LoaderError>> + Send + 'a>>;

/// Wrap loader data with the identity of the artifact actually used to instantiate the plugin.
/// The manager passes the original data back to the loader; unwrapped data opts out of caching.
pub struct HashedPluginData {
    pub(super) hash: String,
    pub(super) data: Box<dyn Any + Send + Sync>,
}

impl HashedPluginData {
    #[must_use]
    pub fn new(loaded_bytes: &[u8], data: Box<dyn Any + Send + Sync>) -> Self {
        Self {
            hash: calculate_hash_for_bytes(loaded_bytes),
            data,
        }
    }
}

pub trait PluginLoader: Send + Sync {
    /// Load a plugin from the specified path. Only return [`HashedPluginData`] if the
    /// loader can identify the exact bytes it loaded without reopening the path.
    fn load<'a>(&'a self, path: &'a Path) -> PluginLoadFuture<'a>;

    /// Check if this loader can handle the given file
    fn can_load(&self, path: &Path) -> bool;

    fn unload(&self, data: Box<dyn Any + Send + Sync>) -> PluginUnloadFuture<'_>;

    /// Checks if the plugin can be safely unloaded.
    fn can_unload(&self) -> bool;

    /// Returns whether callbacks can safely outlive the loader data.
    ///
    /// Return `true` only if invoking or dropping a callback remains safe after
    /// [`Self::unload`]. By default, publishing a command retains the library until restart.
    fn callbacks_own_code(&self) -> bool {
        false
    }

    /// Whether the plugin file at `path` carries a valid signature. Loaders without signing accept every file.
    fn is_signed(&self, _path: &Path) -> bool {
        true
    }

    /// Called once per server tick for loaders that run work of their own, like scheduled plugin tasks.
    fn on_tick(&self, _server: &Arc<Server>) {}

    /// Returns the guest binding language or runtime for a loaded plugin, if known.
    fn binding_language(&self, _data: &(dyn Any + Send + Sync)) -> Option<String> {
        None
    }
}

/// Unified loader error type
#[derive(Error, Debug)]
pub enum LoaderError {
    #[error("Failed to load library: {0}")]
    LibraryLoad(String),

    #[error("Missing plugin metadata")]
    MetadataMissing,

    #[error("Missing plugin entrypoint")]
    EntrypointMissing,

    #[error("Plugin initialization failed: {0}")]
    InitializationFailed(String),

    #[error("Runtime error: {0}")]
    RuntimeError(String),

    #[error("The plugin still has active resources, which will be retained until restart")]
    LibraryInUse,

    #[error("Command callbacks may still be held, retaining plugin resources until restart")]
    CommandsResident,

    #[error("Invalid loader data")]
    InvalidLoaderData,

    #[error(
        "Plugin was built for an incompatible API version. Please rebuild it against this Pumpkin build."
    )]
    ApiVersionMissing,

    #[error(
        "Plugin API version mismatch (plugin {plugin_version}, server {server_version}). Please rebuild it against this Pumpkin build."
    )]
    ApiVersionMismatch {
        plugin_version: u32,
        server_version: u32,
    },

    #[error("Wasm plugin initialization error: {0}")]
    WasmInitializationError(Box<dyn std::error::Error + Send + Sync>),
}
