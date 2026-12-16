#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::significant_drop_in_scrutinee)]
// Not warn event sending macros
#![allow(unused_labels, deprecated)]

use std::{
    any::Any,
    path::Path,
    sync::{Arc, OnceLock},
};

use runtime::PluginRuntime;
use tracing::warn;

use crate::{
    concurrent_store::{LegacyGuestScope, LegacySyncReentry, TokioSpawner},
    plugin::{PluginInitError, WasmPlugin},
    scheduler::TaskScheduler,
    signature::is_wasm_signed,
    state::{FromResource, PluginHostState},
};
use pumpkin_core::{
    plugin::{
        Context, Plugin as CorePlugin, PluginFuture, PluginMetadata,
        loader::{
            HashedPluginData, LoaderError, PluginLoadFuture, PluginLoader, PluginUnloadFuture,
            is_native_library_path,
        },
    },
    server::Server,
};

pub use crate::bindings::pumpkin;

use pumpkin_native_wit::GuestResource;
use wasmtime::component::{Accessor, HasSelf, InstancePre, Linker, Resource, ResourceAny};

use crate::bindings::exports::pumpkin::plugin::plugin_loader::LoaderError as WitLoaderError;
use crate::handlers::{HandlerKind, HandlerObject, HandlerTable, WasmHandlerConsumer};

/// A `plugin` resource an API v0.3 component or native library exports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginInstance {
    Wasm(ResourceAny),
    Native(GuestResource),
}

/// Only API v0.3 plugins export loaders; the host registers none for anything else.
fn no_loaders() -> wasmtime::Error {
    wasmtime::Error::msg("This plugin exports no plugin loaders")
}

fn wrong_instance() -> wasmtime::Error {
    wasmtime::Error::msg("Plugin instance belongs to another kind of plugin")
}

/// The Wasm `plugin` resource `instance` names, or `main` when `None`.
fn wasm_instance(
    instance: Option<PluginInstance>,
    main: ResourceAny,
) -> wasmtime::Result<ResourceAny> {
    match instance {
        None => Ok(main),
        Some(PluginInstance::Wasm(instance)) => Ok(instance),
        Some(PluginInstance::Native(_)) => Err(wrong_instance()),
    }
}

/// The native `plugin` resource `instance` names, or `main` when `None`.
fn native_instance(
    instance: Option<PluginInstance>,
    main: &OnceLock<GuestResource>,
) -> wasmtime::Result<GuestResource> {
    match instance {
        None => main
            .get()
            .copied()
            .ok_or_else(|| wasmtime::Error::msg("Native plugin has no plugin instance yet")),
        Some(PluginInstance::Native(instance)) => Ok(instance),
        Some(PluginInstance::Wasm(_)) => Err(wrong_instance()),
    }
}

use wasmtime::{Engine, Store};

pub mod advancement;
pub mod args;
mod bindings;
pub mod block_entity;
pub mod boss_bar;
pub mod commands;
pub mod common;
pub mod component_loader;
pub mod concurrent_store;
pub mod context;
pub mod datapack;
pub mod display;
pub mod enchantment;
pub mod entity;
pub mod events;
pub mod forms;
pub mod gametest;
pub mod generated_packets;
pub mod gui;
pub mod handlers;
pub mod i18n;
pub mod inventory;
pub mod ipc;
pub mod item_stack;
pub mod java_dialogs;
#[cfg(test)]
mod link_check;
pub mod living_entity;
pub mod logging;
pub mod mob;
pub mod permission;
pub mod player;
pub mod plugin;
pub mod recipe;
pub mod registry;
mod runtime;
pub mod scheduler;
pub mod scoreboard;
pub mod server;
pub mod signature;
pub mod state;
pub mod status_effect;
pub mod text;
pub mod uuid;
mod v0_2;
pub mod world;
pub mod worldgen_worker;

/// The plugin handed to the plugin manager for a loaded wasm plugin.
struct WasmPluginHandle(Arc<WasmPlugin>);

impl CorePlugin for WasmPluginHandle {
    fn on_load(&self, context: Arc<Context>) -> PluginFuture<'_, Result<(), String>> {
        Box::pin(async move {
            runtime::on_load(&self.0, context)
                .await
                .map_err(|err| err.to_string())
                .flatten()
        })
    }

    fn on_unload(&self, context: Arc<Context>) -> PluginFuture<'_, Result<(), String>> {
        Box::pin(async move {
            runtime::on_unload(&self.0, context)
                .await
                .map_err(|err| err.to_string())
                .flatten()
        })
    }

    fn on_ipc_message(
        &self,
        sender: &str,
        message: &[u8],
    ) -> PluginFuture<'_, Result<Vec<u8>, String>> {
        let sender_own = sender.to_owned();
        let message_own = message.to_owned();
        Box::pin(async move {
            runtime::handle_ipc_message(&self.0, None, &sender_own, &message_own)
                .await
                .map_err(|err| err.to_string())
                .flatten()
        })
    }
}

pub struct WasmPluginLoader {
    verify_signatures: bool,
    legacy_sync_reentry: LegacySyncReentry,
    task_scheduler: Arc<TaskScheduler>,
}

impl WasmPluginLoader {
    #[must_use]
    pub fn new(verify_signatures: bool) -> Self {
        if !verify_signatures {
            warn!(
                "Plugin signature verification is disabled. Only do this if you fully trust your plugins and their sources, because unsigned or tampered WASM plugins will be loaded without verification."
            );
        }
        Self {
            verify_signatures,
            legacy_sync_reentry: LegacySyncReentry::new(),
            task_scheduler: Arc::new(TaskScheduler::new()),
        }
    }

    /// Creates a [`NativeWitPluginLoader`] sharing the same cross-plugin reentry policy.
    #[must_use]
    pub fn native_wit_loader(&self) -> NativeWitPluginLoader {
        NativeWitPluginLoader {
            legacy_sync_reentry: self.legacy_sync_reentry.clone(),
            task_scheduler: Arc::new(TaskScheduler::new()),
        }
    }
}

/// Retained by the plugin manager for native WIT plugins.
///
/// Holding a clone of the `libloading::Library` here ensures that on Windows (where
/// `can_unload()` returns `false` and the manager drops the plugin instance while keeping loader
/// data), the DLL is not unloaded via `FreeLibrary`. On platforms that support unloading, the
/// manager calls `unload(data)` which drops this handle alongside the plugin instance.
struct NativeWitLoaderData {
    language: String,
    #[cfg(target_os = "windows")]
    #[expect(
        dead_code,
        reason = "Retained while can_unload() is false so Windows does not call FreeLibrary after PluginManager drops the instance"
    )]
    library: Option<Arc<pumpkin_native_wit::libloading::Library>>,
}

/// Loads native (`cdylib`) shared libraries compiled against Pumpkin's WIT world via `wit-bindgen`.
pub struct NativeWitPluginLoader {
    legacy_sync_reentry: LegacySyncReentry,
    task_scheduler: Arc<TaskScheduler>,
}

impl PluginLoader for NativeWitPluginLoader {
    fn load<'a>(&'a self, path: &'a Path) -> PluginLoadFuture<'a> {
        Box::pin(async {
            let path = path.to_owned();
            let spawner = Arc::new(TokioSpawner::new(tokio::runtime::Handle::current()));
            let (plugin, metadata) = runtime::init_native_plugin(
                &path,
                &self.legacy_sync_reentry,
                Arc::clone(&self.task_scheduler),
                spawner,
            )
            .await
            .map_err(|error| LoaderError::WasmInitializationError(Box::new(error)))?;

            let language = plugin
                .binding_language
                .clone()
                .unwrap_or_else(|| "native-wit".to_string());
            #[cfg(target_os = "windows")]
            let library = runtime::native_library(&plugin);

            Ok((
                Arc::new(WasmPluginHandle(plugin)) as Arc<dyn CorePlugin>,
                metadata,
                Box::new(NativeWitLoaderData {
                    language,
                    #[cfg(target_os = "windows")]
                    library,
                }) as Box<dyn Any + Send + Sync>,
            ))
        })
    }

    fn can_load(&self, path: &Path) -> bool {
        is_native_library_path(path)
            && pumpkin_native_wit::detect_native_wit_world_version(path).is_some()
    }

    fn unload(&self, _data: Box<dyn Any + Send + Sync>) -> PluginUnloadFuture<'_> {
        Box::pin(async { Ok(()) })
    }

    fn can_unload(&self) -> bool {
        !cfg!(target_os = "windows")
    }

    fn is_signed(&self, _path: &Path) -> bool {
        // Native dynamic libraries have no Pumpkin signature format yet, so reject them when
        // `allow_unsigned = false` is configured.
        false
    }

    fn on_tick(&self, server: &Arc<Server>) {
        scheduler::tick(&self.task_scheduler, server);
    }

    fn binding_language(&self, data: &(dyn Any + Send + Sync)) -> Option<String> {
        data.downcast_ref::<NativeWitLoaderData>()
            .map(|loader_data| loader_data.language.clone())
    }
}

impl PluginLoader for WasmPluginLoader {
    fn load<'a>(&'a self, path: &'a Path) -> PluginLoadFuture<'a> {
        Box::pin(async {
            let path = path.to_owned();

            let spawner = Arc::new(TokioSpawner::new(tokio::runtime::Handle::current()));
            let runtime = PluginRuntime::new(
                &path,
                self.legacy_sync_reentry.clone(),
                Arc::clone(&self.task_scheduler),
                spawner,
            )
            .map_err(|error| LoaderError::WasmInitializationError(Box::new(error)))?;
            let bytes = tokio::fs::read(&path).await.map_err(|error| {
                LoaderError::WasmInitializationError(Box::new(PluginInitError::FileReadFailed(
                    error,
                )))
            })?;
            let (plugin, metadata) = runtime
                .init_plugin(&path, &bytes, self.verify_signatures)
                .await
                .map_err(|error| LoaderError::WasmInitializationError(Box::new(error)))?;

            let language = plugin
                .binding_language
                .clone()
                .unwrap_or_else(|| "wasm".to_string());

            Ok((
                Arc::new(WasmPluginHandle(plugin)) as Arc<dyn CorePlugin>,
                metadata,
                Box::new(HashedPluginData::new(&bytes, Box::new(language)))
                    as Box<dyn Any + Send + Sync>,
            ))
        })
    }

    fn can_load(&self, path: &Path) -> bool {
        let ext = path.extension().unwrap_or_default();

        ext.eq_ignore_ascii_case("wasm")
    }

    fn unload(&self, _data: Box<dyn Any + Send + Sync>) -> PluginUnloadFuture<'_> {
        Box::pin(async { Ok(()) })
    }

    fn can_unload(&self) -> bool {
        true
    }

    fn is_signed(&self, path: &Path) -> bool {
        let wasm_bytes = std::fs::read(path).unwrap_or_default();
        is_wasm_signed(&wasm_bytes)
    }

    fn on_tick(&self, server: &Arc<Server>) {
        scheduler::tick(&self.task_scheduler, server);
    }

    fn binding_language(&self, data: &(dyn Any + Send + Sync)) -> Option<String> {
        data.downcast_ref::<String>().cloned()
    }
}

/// The plugin API versions the host loads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApiVersion {
    /// Run on the v0.3 host through the shims in [`v0_2`].
    V0_2,
    V0_3,
}

impl ApiVersion {
    /// The API version a `major.minor.patch` package version belongs to.
    #[must_use]
    pub fn from_package_version(version: &str) -> Option<Self> {
        // WIT package versions are `0.major.minor` while the API is unstable.
        if version.starts_with("0.3.") {
            Some(Self::V0_3)
        } else if version.starts_with("0.2.") {
            Some(Self::V0_2)
        } else {
            None
        }
    }
}

/// A plugin instance backed either by a Wasmtime component or a native (`cdylib`) WIT library.
pub enum Plugin {
    /// The component's exports and the `plugin` resource it is loaded as.
    Wasm(Box<bindings::Plugin>, ResourceAny),
    /// The library's exports and the `plugin` resource `init-plugin` constructs.
    Native(Arc<bindings::native::Plugin>, OnceLock<GuestResource>),
    WasmV0_2(Box<bindings::v0_2::Plugin>),
    NativeV0_2(Arc<bindings::v0_2::native::Plugin>),
}

/// Calls handler `$id`: a method on its object for API v0.3, the `handle-*` export for v0.2. When
/// a v0.3 handler is gone it discards `$resources` and evaluates to `$skip`. Native calls run on
/// the concurrent store runner.
macro_rules! call_handler {
    (
        $plugin:expr, $guest:ident, $id:expr, $kind:ident, skip $skip:expr, [$($resource:ident),*],
        wasm |$wasm:ident, $wasm_object:ident| $wasm_call:expr,
        native |$native:ident, $native_object:ident| $native_call:expr,
        v0_2 wasm |$wasm_v0_2:ident| $wasm_v0_2_call:expr,
        v0_2 native |$native_v0_2:ident| $native_v0_2_call:expr $(,)?
    ) => {
        match $plugin {
            Plugin::WasmV0_2($wasm_v0_2) => $wasm_v0_2_call,
            Plugin::NativeV0_2($native_v0_2) => {
                let $native_v0_2 = Arc::clone($native_v0_2);
                $guest.call_native_concurrent(move || $native_v0_2_call).await
            }
            Plugin::Wasm(..) | Plugin::Native(..) => {
                let table = handler_table($guest);
                match ($plugin, table.begin($id, HandlerKind::$kind)) {
                    (Plugin::Wasm($wasm, _), Some(HandlerObject::Wasm($wasm_object))) => {
                        let result = $wasm_call;
                        $plugin.end_handler_call($guest, &table, $id).await?;
                        result
                    }
                    (Plugin::Native($native, _), Some(HandlerObject::Native($native_object))) => {
                        let $native = Arc::clone($native);
                        let result = $guest.call_native_concurrent(move || $native_call).await;
                        $plugin.end_handler_call($guest, &table, $id).await?;
                        result
                    }
                    (_, object) => {
                        if object.is_some() {
                            let _ = table.end($id);
                        }
                        tracing::debug!(id = $id, kind = ?HandlerKind::$kind, "Plugin has no such handler");
                        $guest.with(|mut store| {
                            $(store.data_mut().discard($resource);)*
                        });
                        $skip
                    }
                }
            }
        }
    };
}

/// The handler objects of the store `guest` runs in.
fn handler_table(guest: &mut LegacyGuestScope<'_, PluginHostState>) -> Arc<HandlerTable> {
    guest.with(|mut store| Arc::clone(&store.data_mut().handlers))
}

fn no_handler(id: u32, kind: HandlerKind) -> wasmtime::Error {
    wasmtime::Error::msg(format!("Plugin has no {kind:?} handler {id}"))
}

/// Builds [`PluginMetadata`] from any API version's metadata record.
macro_rules! plugin_metadata {
    ($metadata:expr) => {{
        let metadata = $metadata;
        PluginMetadata {
            name: metadata.name,
            version: metadata.version,
            authors: metadata.authors,
            description: metadata.description,
            dependencies: metadata.dependencies,
            permissions: metadata.permissions,
        }
    }};
}

impl Plugin {
    #[must_use]
    pub const fn is_native(&self) -> bool {
        matches!(self, Self::Native(..) | Self::NativeV0_2(_))
    }

    #[must_use]
    pub fn native_library(&self) -> Option<Arc<pumpkin_native_wit::libloading::Library>> {
        match self {
            Self::Wasm(..) | Self::WasmV0_2(_) => None,
            Self::Native(plugin, _) => Some(plugin.library()),
            Self::NativeV0_2(plugin) => Some(plugin.library()),
        }
    }

    pub fn attach_concurrent_store(
        &self,
        runner: Arc<dyn pumpkin_native_wit::ConcurrentStoreRunner<PluginHostState>>,
    ) {
        match self {
            Self::Native(plugin, _) => plugin.attach_concurrent_store(runner),
            Self::NativeV0_2(plugin) => plugin.attach_concurrent_store(runner),
            Self::Wasm(..) | Self::WasmV0_2(_) => {}
        }
    }

    pub async fn call_init_plugin(
        &self,
        guest: &mut LegacyGuestScope<'_, PluginHostState>,
    ) -> wasmtime::Result<()> {
        match self {
            // Constructed with its `plugin` resource when instantiated.
            Self::Wasm(..) => Ok(()),
            Self::WasmV0_2(plugin) => guest.call(plugin.func_init_plugin(), ()).await,
            Self::Native(plugin, main) => {
                let plugin = Arc::clone(plugin);
                let instance = guest
                    .call_native_concurrent(move || plugin.call_plugin_new())
                    .await?;
                main.set(instance)
                    .map_err(|_| wasmtime::Error::msg("Native plugin was already initialized"))?;
                self.pipe_handlers(guest, None).await
            }
            Self::NativeV0_2(plugin) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || plugin.call_init_plugin())
                    .await
            }
        }
    }

    /// Returns the metadata of `instance`, a plugin one of the component's loaders loaded, or of
    /// the plugin the component is loaded as when `None`.
    pub async fn call_get_metadata(
        &self,
        guest: &mut LegacyGuestScope<'_, PluginHostState>,
        instance: Option<PluginInstance>,
    ) -> wasmtime::Result<PluginMetadata> {
        match self {
            Self::Wasm(plugin, main) => {
                let this = wasm_instance(instance, *main)?;
                guest
                    .call_with(|accessor| async move {
                        plugin
                            .pumpkin_plugin_plugin_instance()
                            .plugin()
                            .call_metadata(accessor, this)
                            .await
                    })
                    .await
                    .map(|metadata| plugin_metadata!(metadata))
            }
            Self::WasmV0_2(plugin) => guest
                .call(plugin.pumpkin_plugin_metadata().func_get_metadata(), ())
                .await
                .map(|(metadata,)| plugin_metadata!(metadata)),
            Self::Native(plugin, main) => {
                let (plugin, this) = (Arc::clone(plugin), native_instance(instance, main)?);
                guest
                    .call_native_concurrent(move || {
                        plugin
                            .call_plugin_metadata(this)
                            .map(|metadata| plugin_metadata!(metadata))
                    })
                    .await
            }
            Self::NativeV0_2(plugin) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || {
                        plugin
                            .call_get_metadata()
                            .map(|metadata| plugin_metadata!(metadata))
                    })
                    .await
            }
        }
    }

    /// Calls `on-load` on `instance`, see [`Self::call_get_metadata`].
    pub async fn call_on_load(
        &self,
        guest: &mut LegacyGuestScope<'_, PluginHostState>,
        instance: Option<PluginInstance>,
        context: Resource<pumpkin::plugin::context::Context>,
    ) -> wasmtime::Result<Result<(), String>> {
        let result = match self {
            Self::Wasm(plugin, main) => {
                let this = wasm_instance(instance, *main)?;
                guest
                    .call_with(|accessor| async move {
                        plugin
                            .pumpkin_plugin_plugin_instance()
                            .plugin()
                            .call_on_load(accessor, this, context)
                            .await
                    })
                    .await
            }
            Self::WasmV0_2(plugin) => guest
                .call(plugin.func_on_load(), (context,))
                .await
                .map(|(result,)| result),
            Self::Native(plugin, main) => {
                let (plugin, this) = (Arc::clone(plugin), native_instance(instance, main)?);
                guest
                    .call_native_concurrent(move || plugin.call_plugin_on_load(this, context))
                    .await
            }
            Self::NativeV0_2(plugin) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || plugin.call_on_load(context))
                    .await
            }
        };
        self.drop_released_handlers(guest).await?;
        result
    }

    /// Calls `on-unload` on `instance`, see [`Self::call_get_metadata`].
    pub async fn call_on_unload(
        &self,
        guest: &mut LegacyGuestScope<'_, PluginHostState>,
        instance: Option<PluginInstance>,
        context: Resource<pumpkin::plugin::context::Context>,
    ) -> wasmtime::Result<Result<(), String>> {
        let result = match self {
            Self::Wasm(plugin, main) => {
                let this = wasm_instance(instance, *main)?;
                guest
                    .call_with(|accessor| async move {
                        plugin
                            .pumpkin_plugin_plugin_instance()
                            .plugin()
                            .call_on_unload(accessor, this, context)
                            .await
                    })
                    .await
            }
            Self::WasmV0_2(plugin) => guest
                .call(plugin.func_on_unload(), (context,))
                .await
                .map(|(result,)| result),
            Self::Native(plugin, main) => {
                let (plugin, this) = (Arc::clone(plugin), native_instance(instance, main)?);
                guest
                    .call_native_concurrent(move || plugin.call_plugin_on_unload(this, context))
                    .await
            }
            Self::NativeV0_2(plugin) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || plugin.call_on_unload(context))
                    .await
            }
        };
        // Everything the plugin registered goes away once its `on-unload` returns.
        handler_table(guest).release_owner(instance);
        self.drop_released_handlers(guest).await?;
        result
    }

    /// Hands an IPC message to `instance`, see [`Self::call_get_metadata`].
    pub async fn call_handle_ipc_message(
        &self,
        guest: &mut LegacyGuestScope<'_, PluginHostState>,
        instance: Option<PluginInstance>,
        sender: String,
        message: Vec<u8>,
    ) -> wasmtime::Result<Result<Vec<u8>, String>> {
        match self {
            Self::Wasm(plugin, main) => {
                let this = wasm_instance(instance, *main)?;
                guest
                    .call_with(|accessor| async move {
                        plugin
                            .pumpkin_plugin_plugin_instance()
                            .plugin()
                            .call_on_ipc_message(accessor, this, sender, message)
                            .await
                    })
                    .await
            }
            Self::WasmV0_2(plugin) => {
                let function = *plugin.func_handle_ipc_message().func();
                guest
                    .call_func::<(String, Vec<u8>), (Result<Vec<u8>, String>,)>(
                        function,
                        (sender, message),
                    )
                    .await
                    .map(|(result,)| result)
            }
            Self::Native(plugin, main) => {
                let (plugin, this) = (Arc::clone(plugin), native_instance(instance, main)?);
                guest
                    .call_native_concurrent(move || {
                        plugin.call_plugin_on_ipc_message(this, &sender, &message)
                    })
                    .await
            }
            Self::NativeV0_2(plugin) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || {
                        plugin.call_handle_ipc_message(&sender, &message)
                    })
                    .await
            }
        }
    }

    /// Asks the plugin's loader `loader` whether it loads the file at `path`.
    pub async fn call_loader_can_load(
        &self,
        guest: &mut LegacyGuestScope<'_, PluginHostState>,
        loader: u32,
        path: String,
    ) -> wasmtime::Result<bool> {
        match self {
            Self::Wasm(plugin, _) => {
                guest
                    .call_with(|accessor| async move {
                        plugin
                            .pumpkin_plugin_plugin_loader()
                            .call_can_load(accessor, loader, path)
                            .await
                    })
                    .await
            }
            Self::Native(plugin, _) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || plugin.call_can_load(loader, &path))
                    .await
            }
            _ => Err(no_loaders()),
        }
    }

    /// Has the plugin's loader `loader` load the file at `path`.
    pub async fn call_loader_load(
        &self,
        guest: &mut LegacyGuestScope<'_, PluginHostState>,
        loader: u32,
        path: String,
    ) -> wasmtime::Result<Result<PluginInstance, WitLoaderError>> {
        let loaded = match self {
            Self::Wasm(plugin, _) => guest
                .call_with(|accessor| async move {
                    plugin
                        .pumpkin_plugin_plugin_loader()
                        .call_load(accessor, loader, path)
                        .await
                })
                .await
                .map(|result| result.map(PluginInstance::Wasm)),
            Self::Native(plugin, _) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || plugin.call_load(loader, &path))
                    .await
                    .map(|result| result.map(PluginInstance::Native))
            }
            _ => Err(no_loaders()),
        };
        if let Ok(Ok(instance)) = &loaded {
            self.pipe_handlers(guest, Some(*instance)).await?;
        }
        loaded
    }

    /// Reads the handler stream of `instance`, or of the plugin the component is loaded as when
    /// `None`, into the store's handler table. Call it right after the plugin is created, before
    /// any of its code can register a handler.
    async fn pipe_handlers(
        &self,
        guest: &mut LegacyGuestScope<'_, PluginHostState>,
        instance: Option<PluginInstance>,
    ) -> wasmtime::Result<()> {
        match self {
            Self::Wasm(plugin, main) => {
                let this = wasm_instance(instance, *main)?;
                guest
                    .call_with(|accessor| async move {
                        let reader = plugin
                            .pumpkin_plugin_plugin_instance()
                            .plugin()
                            .call_handlers(accessor, this)
                            .await?;
                        accessor.with(|mut access| {
                            reader.pipe(&mut access, WasmHandlerConsumer { owner: instance })
                        })
                    })
                    .await
            }
            Self::Native(plugin, main) => {
                let table = handler_table(guest);
                let (plugin, this) = (Arc::clone(plugin), native_instance(instance, main)?);
                let reader = guest
                    .call_native_concurrent(move || plugin.call_plugin_handlers(this))
                    .await?;
                reader.pipe(move |item: handlers::NativeNewHandler| {
                    table.insert(instance, item.id, item.handler.into());
                });
                Ok(())
            }
            Self::WasmV0_2(_) | Self::NativeV0_2(_) => Ok(()),
        }
    }

    /// Asks the plugin's loader `loader` whether its plugins unload while the server runs.
    pub async fn call_loader_can_unload(
        &self,
        guest: &mut LegacyGuestScope<'_, PluginHostState>,
        loader: u32,
    ) -> wasmtime::Result<bool> {
        match self {
            Self::Wasm(plugin, _) => {
                guest
                    .call_with(|accessor| async move {
                        plugin
                            .pumpkin_plugin_plugin_loader()
                            .call_can_unload(accessor, loader)
                            .await
                    })
                    .await
            }
            Self::Native(plugin, _) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || plugin.call_can_unload(loader))
                    .await
            }
            _ => Err(no_loaders()),
        }
    }

    /// Has the plugin's loader `loader` release `instance`, after its `on-unload`.
    pub async fn call_loader_unload(
        &self,
        guest: &mut LegacyGuestScope<'_, PluginHostState>,
        loader: u32,
        instance: PluginInstance,
    ) -> wasmtime::Result<Result<(), WitLoaderError>> {
        match (self, instance) {
            (Self::Wasm(plugin, _), PluginInstance::Wasm(instance)) => {
                guest
                    .call_with(|accessor| async move {
                        plugin
                            .pumpkin_plugin_plugin_loader()
                            .call_unload(accessor, loader, instance)
                            .await
                    })
                    .await
            }
            (Self::Native(plugin, _), PluginInstance::Native(instance)) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || plugin.call_unload(loader, instance))
                    .await
            }
            (Self::Wasm(..) | Self::Native(..), _) => Err(wrong_instance()),
            _ => Err(no_loaders()),
        }
    }

    /// Drops the host's handle to a plugin a loader loaded, which runs its destructor.
    pub async fn drop_instance(
        &self,
        guest: &mut LegacyGuestScope<'_, PluginHostState>,
        instance: PluginInstance,
    ) -> wasmtime::Result<()> {
        match (self, instance) {
            (Self::Native(plugin, _), PluginInstance::Native(instance)) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || plugin.drop_guest_resource(instance))
                    .await
            }
            (_, PluginInstance::Wasm(instance)) => {
                guest
                    .call_with(|accessor| instance.resource_drop_concurrent(accessor))
                    .await
            }
            (_, PluginInstance::Native(_)) => Err(wrong_instance()),
        }
    }

    /// Drops `objects`, which runs the plugin's destructor for each.
    async fn drop_handlers(
        &self,
        guest: &mut LegacyGuestScope<'_, PluginHostState>,
        objects: Vec<HandlerObject>,
    ) -> wasmtime::Result<()> {
        for object in objects {
            match (self, object) {
                (_, HandlerObject::Wasm(object)) => {
                    guest
                        .call_with(|accessor| object.resource_drop_concurrent(accessor))
                        .await?;
                }
                (Self::Native(plugin, _), HandlerObject::Native(object)) => {
                    let plugin = Arc::clone(plugin);
                    guest
                        .call_native_concurrent(move || plugin.drop_guest_resource(object))
                        .await?;
                }
                (_, HandlerObject::Native(_)) => return Err(wrong_instance()),
            }
        }
        Ok(())
    }

    /// Drops the handler objects released during calls into the plugin that have returned.
    async fn drop_released_handlers(
        &self,
        guest: &mut LegacyGuestScope<'_, PluginHostState>,
    ) -> wasmtime::Result<()> {
        let released = handler_table(guest).take_pending_drops();
        self.drop_handlers(guest, released).await
    }

    /// Ends a call begun with [`HandlerTable::begin`].
    async fn end_handler_call(
        &self,
        guest: &mut LegacyGuestScope<'_, PluginHostState>,
        table: &HandlerTable,
        id: u32,
    ) -> wasmtime::Result<()> {
        let mut released = table.take_pending_drops();
        released.extend(table.end(id));
        self.drop_handlers(guest, released).await
    }

    pub async fn call_handle_task(
        &self,
        guest: &mut LegacyGuestScope<'_, PluginHostState>,
        handler_id: u32,
        server: Resource<pumpkin::plugin::server::Server>,
        last_run: bool,
    ) -> wasmtime::Result<()> {
        let result = call_handler!(
            self, guest, handler_id, Task, skip Ok(()), [server],
            wasm |plugin, object| guest
                .call_with(|accessor| async move {
                    plugin
                        .pumpkin_plugin_handlers()
                        .task_handler()
                        .call_run(accessor, object, server)
                        .await
                })
                .await,
            native |plugin, object| plugin.call_task_handler_run(object, server),
            v0_2 wasm |plugin| guest
                .call(plugin.func_handle_task(), (handler_id, server))
                .await,
            v0_2 native |plugin| plugin.call_handle_task(handler_id, server),
        );
        if last_run && matches!(self, Self::Wasm(..) | Self::Native(..)) {
            handler_table(guest).release(handler_id);
            self.drop_released_handlers(guest).await?;
        }
        result
    }

    pub async fn call_handle_event(
        &self,
        guest: &mut LegacyGuestScope<'_, PluginHostState>,
        handler_id: u32,
        server: Resource<pumpkin::plugin::server::Server>,
        event: Resource<pumpkin::plugin::event::Event>,
    ) -> wasmtime::Result<()> {
        // A handler that was unregistered stays registered with the server, so a missing object
        // is expected here.
        call_handler!(
            self, guest, handler_id, Event, skip Ok(()), [server],
            wasm |plugin, object| guest
                .call_with(|accessor| async move {
                    plugin
                        .pumpkin_plugin_handlers()
                        .event_handler()
                        .call_handle(accessor, object, server, event)
                        .await
                })
                .await,
            native |plugin, object| plugin.call_event_handler_handle(object, server, event),
            v0_2 wasm |plugin| {
                let function = *plugin.func_handle_event().func();
                guest
                    .call_func::<(
                        u32,
                        Resource<pumpkin::plugin::server::Server>,
                        Resource<pumpkin::plugin::event::Event>,
                    ), ()>(function, (handler_id, server, event))
                    .await
            },
            v0_2 native |plugin| plugin.call_handle_event(handler_id, server, event),
        )
    }

    pub async fn call_handle_command(
        &self,
        guest: &mut LegacyGuestScope<'_, PluginHostState>,
        handler_id: u32,
        sender: Resource<pumpkin::plugin::command::CommandSender>,
        server: Resource<pumpkin::plugin::server::Server>,
        args: Resource<pumpkin::plugin::command::ConsumedArgs>,
    ) -> wasmtime::Result<Result<i32, pumpkin::plugin::command::CommandError>> {
        call_handler!(
            self, guest, handler_id, Command,
            skip Err(no_handler(handler_id, HandlerKind::Command)), [sender, server, args],
            wasm |plugin, object| guest
                .call_with(|accessor| async move {
                    plugin
                        .pumpkin_plugin_handlers()
                        .command_handler()
                        .call_execute(accessor, object, sender, server, args)
                        .await
                })
                .await,
            native |plugin, object| plugin.call_command_handler_execute(object, sender, server, args),
            v0_2 wasm |plugin| guest
                .call(plugin.func_handle_command(), (handler_id, sender, server, args))
                .await
                .map(|(result,)| result),
            v0_2 native |plugin| plugin.call_handle_command(handler_id, sender, server, args),
        )
    }

    pub async fn call_handle_command_suggestion(
        &self,
        guest: &mut LegacyGuestScope<'_, PluginHostState>,
        handler_id: u32,
        sender: Resource<pumpkin::plugin::command::CommandSender>,
        server: Resource<pumpkin::plugin::server::Server>,
        request: pumpkin::plugin::command::SuggestionRequest,
    ) -> wasmtime::Result<pumpkin::plugin::command::CommandSuggestions> {
        call_handler!(
            self, guest, handler_id, Suggestion,
            skip Err(no_handler(handler_id, HandlerKind::Suggestion)), [sender, server],
            wasm |plugin, object| guest
                .call_with(|accessor| async move {
                    plugin
                        .pumpkin_plugin_handlers()
                        .suggestion_handler()
                        .call_suggest(accessor, object, sender, server, request)
                        .await
                })
                .await,
            native |plugin, object| {
                plugin.call_suggestion_handler_suggest(object, sender, server, &request)
            },
            v0_2 wasm |plugin| guest
                .call(
                    plugin.func_handle_command_suggestion(),
                    (handler_id, sender, server, request),
                )
                .await
                .map(|(result,)| result),
            v0_2 native |plugin| {
                plugin.call_handle_command_suggestion(handler_id, sender, server, &request)
            },
        )
    }

    pub async fn call_handle_ai_goal_start(
        &self,
        guest: &mut LegacyGuestScope<'_, PluginHostState>,
        goal_id: u32,
        server: Resource<pumpkin::plugin::server::Server>,
        entity: Resource<pumpkin::plugin::world::Entity>,
    ) -> wasmtime::Result<()> {
        call_handler!(
            self, guest, goal_id, AiGoal, skip Ok(()), [server, entity],
            wasm |plugin, object| guest
                .call_with(|accessor| async move {
                    plugin
                        .pumpkin_plugin_handlers()
                        .ai_goal()
                        .call_start(accessor, object, server, entity)
                        .await
                })
                .await,
            native |plugin, object| plugin.call_ai_goal_start(object, server, entity),
            v0_2 wasm |plugin| guest
                .call(plugin.func_handle_ai_goal_start(), (goal_id, server, entity))
                .await,
            v0_2 native |plugin| plugin.call_handle_ai_goal_start(goal_id, server, entity),
        )
    }

    pub async fn call_handle_ai_goal_tick(
        &self,
        guest: &mut LegacyGuestScope<'_, PluginHostState>,
        goal_id: u32,
        server: Resource<pumpkin::plugin::server::Server>,
        entity: Resource<pumpkin::plugin::world::Entity>,
    ) -> wasmtime::Result<()> {
        call_handler!(
            self, guest, goal_id, AiGoal, skip Ok(()), [server, entity],
            wasm |plugin, object| guest
                .call_with(|accessor| async move {
                    plugin
                        .pumpkin_plugin_handlers()
                        .ai_goal()
                        .call_tick(accessor, object, server, entity)
                        .await
                })
                .await,
            native |plugin, object| plugin.call_ai_goal_tick(object, server, entity),
            v0_2 wasm |plugin| guest
                .call(plugin.func_handle_ai_goal_tick(), (goal_id, server, entity))
                .await,
            v0_2 native |plugin| plugin.call_handle_ai_goal_tick(goal_id, server, entity),
        )
    }

    pub async fn call_handle_ai_goal_stop(
        &self,
        guest: &mut LegacyGuestScope<'_, PluginHostState>,
        goal_id: u32,
        server: Resource<pumpkin::plugin::server::Server>,
        entity: Resource<pumpkin::plugin::world::Entity>,
    ) -> wasmtime::Result<()> {
        call_handler!(
            self, guest, goal_id, AiGoal, skip Ok(()), [server, entity],
            wasm |plugin, object| guest
                .call_with(|accessor| async move {
                    plugin
                        .pumpkin_plugin_handlers()
                        .ai_goal()
                        .call_stop(accessor, object, server, entity)
                        .await
                })
                .await,
            native |plugin, object| plugin.call_ai_goal_stop(object, server, entity),
            v0_2 wasm |plugin| guest
                .call(plugin.func_handle_ai_goal_stop(), (goal_id, server, entity))
                .await,
            v0_2 native |plugin| plugin.call_handle_ai_goal_stop(goal_id, server, entity),
        )
    }

    pub async fn call_handle_generate_phase(
        &self,
        guest: &mut LegacyGuestScope<'_, PluginHostState>,
        generator_id: u32,
        phase: pumpkin::plugin::world::GenerationPhase,
        buffer: Resource<pumpkin::plugin::world::ChunkBuffer>,
    ) -> wasmtime::Result<()> {
        call_handler!(
            self, guest, generator_id, ChunkGenerator, skip Ok(()), [buffer],
            wasm |plugin, object| guest
                .call_with(|accessor| async move {
                    plugin
                        .pumpkin_plugin_handlers()
                        .chunk_generator()
                        .call_generate(accessor, object, phase, buffer)
                        .await
                })
                .await,
            native |plugin, object| plugin.call_chunk_generator_generate(object, phase, buffer),
            v0_2 wasm |plugin| guest
                .call(plugin.func_handle_generate_phase(), (generator_id, phase, buffer))
                .await,
            v0_2 native |plugin| plugin.call_handle_generate_phase(generator_id, phase, buffer),
        )
    }
}

fn active_plugin(
    accessor: &Accessor<PluginHostState, HasSelf<PluginHostState>>,
) -> wasmtime::Result<std::sync::Arc<crate::plugin::WasmPlugin>> {
    accessor.with(|mut host| {
        host.get()
            .plugin
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .ok_or_else(|| wasmtime::Error::msg("Plugin instance not available"))
    })
}

/// Runs synchronous server work on Tokio's blocking pool without holding a store borrow
///
/// Callbacks from `operation` inherit the active guest call's chain and root admission
/// The reentry depth is checked before the operation is spawned
pub(crate) async fn run_blocking<R: Send + 'static>(
    accessor: &Accessor<PluginHostState, HasSelf<PluginHostState>>,
    operation: impl FnOnce() -> R + Send + 'static,
) -> wasmtime::Result<R> {
    active_plugin(accessor)?
        .store
        .spawn_blocking_in_active_context(operation)
        .await
}

/// Awaits host work with the active guest call's chain and root admission
///
/// Use this when the operation can call back into plugins so callbacks stay in the same chain
/// The reentry depth is checked before the future is polled
pub(crate) async fn in_active_context<R>(
    accessor: &Accessor<PluginHostState, HasSelf<PluginHostState>>,
    future: impl std::future::Future<Output = R>,
) -> wasmtime::Result<R> {
    active_plugin(accessor)?
        .store
        .in_active_context(async {
            if let Some(writer) = pumpkin_plugin_runtime::current_packet_writer() {
                pumpkin_core::net::bedrock::scope_packet_writer(writer, future).await
            } else {
                future.await
            }
        })
        .await
}

/// Resource-table access from an [`Accessor`] without holding the store borrow across an
/// `.await`.
pub(crate) trait AccessorExt {
    fn get_res<T: FromResource>(&self, res: &Resource<T>) -> wasmtime::Result<T::Internal>
    where
        T::Internal: Clone;
    fn take_res<T: FromResource>(&self, res: Resource<T>) -> wasmtime::Result<T::Internal>;
    fn add_res<T: FromResource>(&self, item: T::Internal) -> wasmtime::Result<Resource<T>>;
    fn server(&self) -> wasmtime::Result<std::sync::Arc<pumpkin_core::server::Server>>;
}

impl AccessorExt for Accessor<PluginHostState, HasSelf<PluginHostState>> {
    fn get_res<T: FromResource>(&self, res: &Resource<T>) -> wasmtime::Result<T::Internal>
    where
        T::Internal: Clone,
    {
        self.with(|mut host| host.get().get(res).cloned())
    }

    fn take_res<T: FromResource>(&self, res: Resource<T>) -> wasmtime::Result<T::Internal> {
        self.with(|mut host| host.get().take(res))
    }

    fn add_res<T: FromResource>(&self, item: T::Internal) -> wasmtime::Result<Resource<T>> {
        self.with(|mut host| host.get().add(item))
    }

    fn server(&self) -> wasmtime::Result<std::sync::Arc<pumpkin_core::server::Server>> {
        self.with(|mut host| host.get().require_server().cloned())
    }
}

/// Server access for synchronous host imports, which work on the host state directly instead of
/// through an [`Accessor`].
pub(crate) trait RequireServer {
    /// Borrows the server, failing if the host state has none set.
    fn require_server(&self) -> wasmtime::Result<&std::sync::Arc<pumpkin_core::server::Server>>;
}

impl RequireServer for PluginHostState {
    fn require_server(&self) -> wasmtime::Result<&std::sync::Arc<pumpkin_core::server::Server>> {
        self.server
            .as_ref()
            .ok_or_else(|| wasmtime::Error::msg("Server not available"))
    }
}

/// Locking for a standard [`Mutex`](std::sync::Mutex) that ignores poisoning.
///
/// Returns the guard even after a panic has poisoned the mutex
/// The protected data is left as the panicking thread left it, with no validation or repair
pub(crate) trait LockIgnorePoison<T: ?Sized> {
    /// Locks the mutex, taking the guard out of the poison error if it was poisoned.
    fn lock_ignore_poison(&self) -> std::sync::MutexGuard<'_, T>;
}

impl<T: ?Sized> LockIgnorePoison<T> for std::sync::Mutex<T> {
    fn lock_ignore_poison(&self) -> std::sync::MutexGuard<'_, T> {
        self.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Locking for a standard [`RwLock`](std::sync::RwLock) that ignores poisoning, see
/// [`LockIgnorePoison`].
pub(crate) trait RwLockIgnorePoison<T: ?Sized> {
    /// Takes a read lock, taking the guard out of the poison error if it was poisoned.
    fn read_ignore_poison(&self) -> std::sync::RwLockReadGuard<'_, T>;

    /// Takes a write lock, taking the guard out of the poison error if it was poisoned.
    fn write_ignore_poison(&self) -> std::sync::RwLockWriteGuard<'_, T>;
}

impl<T: ?Sized> RwLockIgnorePoison<T> for std::sync::RwLock<T> {
    fn read_ignore_poison(&self) -> std::sync::RwLockReadGuard<'_, T> {
        self.read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write_ignore_poison(&self) -> std::sync::RwLockWriteGuard<'_, T> {
        self.write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

mod resource_with {
    use super::pumpkin::plugin;
    use crate::{
        args::OwnedArg,
        state::{
            ChunkBuffer, FromResource, InventoryProvider, ScoreboardProvider, WasmCommand,
            WasmCommandNode,
        },
    };
    use pumpkin_core::{
        command::CommandSender,
        entity::{EntityBase, player::Player},
        plugin::{Context, QueuedEvent, api::gui::PluginGui},
        server::{RecipeManager, Server},
        world::World,
    };
    use pumpkin_util::text::TextComponent;
    use std::collections::HashMap;
    use std::sync::{Arc, Weak};
    use tokio::sync::Mutex;

    impl FromResource for plugin::server::Server {
        type Internal = Arc<Server>;
    }
    impl FromResource for plugin::context::Context {
        type Internal = Arc<Context>;
    }
    impl FromResource for plugin::context::EventRegistration {
        type Internal = crate::context::EventRegistration;
    }
    impl FromResource for plugin::scheduler::ScheduledTask {
        type Internal = crate::scheduler::ScheduledTaskHandle;
    }
    impl FromResource for plugin::player::Player {
        type Internal = Arc<Player>;
    }
    impl FromResource for plugin::player::JavaPlayer {
        type Internal = Arc<Player>;
    }
    impl FromResource for plugin::player::BedrockPlayer {
        type Internal = Arc<Player>;
    }
    impl FromResource for plugin::world::Entity {
        type Internal = Arc<dyn EntityBase>;
    }
    impl FromResource for plugin::world::World {
        type Internal = Arc<World>;
    }
    impl FromResource for plugin::world::Chunk {
        type Internal = (Arc<World>, Weak<pumpkin_world::chunk::ChunkData>);
    }
    impl FromResource for plugin::world::WorldBorder {
        type Internal = Arc<World>;
    }

    impl FromResource for plugin::scoreboard::Scoreboard {
        type Internal = ScoreboardProvider;
    }
    impl FromResource for plugin::scoreboard::BedrockScoreboard {
        type Internal = Arc<Player>;
    }
    impl FromResource for plugin::gui::Gui {
        type Internal = Arc<Mutex<PluginGui>>;
    }
    impl FromResource for plugin::boss_bar::BossBar {
        type Internal = Arc<crate::boss_bar::PluginBossBarHandle>;
    }
    impl FromResource for plugin::text::TextComponent {
        type Internal = TextComponent;
    }
    impl FromResource for plugin::command::Command {
        type Internal = WasmCommand;
    }
    impl FromResource for plugin::command::CommandSender {
        type Internal = CommandSender;
    }
    impl FromResource for plugin::command::ConsumedArgs {
        type Internal = HashMap<String, OwnedArg>;
    }
    impl FromResource for plugin::command::CommandNode {
        type Internal = WasmCommandNode;
    }
    impl FromResource for plugin::item_stack::ItemStack {
        type Internal = Arc<Mutex<pumpkin_data::item_stack::ItemStack>>;
    }
    impl FromResource for plugin::recipe::RecipeManager {
        type Internal = Arc<RecipeManager>;
    }
    impl FromResource for plugin::enchantments::EnchantmentManager {
        type Internal = Arc<pumpkin_core::server::enchantment::EnchantmentManager>;
    }
    impl FromResource for plugin::server::OpManager {
        type Internal = Arc<Server>;
    }
    impl FromResource for plugin::server::BanManager {
        type Internal = Arc<Server>;
    }
    impl FromResource for plugin::server::WhitelistManager {
        type Internal = Arc<Server>;
    }
    impl FromResource for plugin::server::DatapackManager {
        type Internal = Arc<Server>;
    }

    #[allow(clippy::wildcard_imports)]
    mod block_entities {
        use super::super::pumpkin::plugin;
        use crate::state::{ContainerBlockEntity, FromResource};
        use pumpkin_core::block::entities::*;
        use std::sync::Arc;

        impl FromResource for plugin::block_entity::BlockEntity {
            type Internal = Arc<dyn BlockEntity>;
        }
        impl FromResource for plugin::block_entity::BannerBlockEntity {
            type Internal = Arc<banner::BannerBlockEntity>;
        }
        impl FromResource for plugin::block_entity::BarrelBlockEntity {
            type Internal = Arc<barrel::BarrelBlockEntity>;
        }
        impl FromResource for plugin::block_entity::BeaconBlockEntity {
            type Internal = Arc<beacon::BeaconBlockEntity>;
        }
        impl FromResource for plugin::block_entity::BedBlockEntity {
            type Internal = Arc<bed::BedBlockEntity>;
        }
        impl FromResource for plugin::block_entity::BeehiveBlockEntity {
            type Internal = Arc<beehive::BeehiveBlockEntity>;
        }
        impl FromResource for plugin::block_entity::BellBlockEntity {
            type Internal = Arc<bell::BellBlockEntity>;
        }
        impl FromResource for plugin::block_entity::BlastingFurnaceBlockEntity {
            type Internal = Arc<blasting_furnace::BlastingFurnaceBlockEntity>;
        }
        impl FromResource for plugin::block_entity::BrewingStandBlockEntity {
            type Internal = Arc<brewing_stand::BrewingStandBlockEntity>;
        }
        impl FromResource for plugin::block_entity::BrushableBlockBlockEntity {
            type Internal = Arc<brushable_block::BrushableBlockBlockEntity>;
        }
        impl FromResource for plugin::block_entity::CalibratedSculkSensorBlockEntity {
            type Internal = Arc<calibrated_sculk_sensor::CalibratedSculkSensorBlockEntity>;
        }
        impl FromResource for plugin::block_entity::CampfireBlockEntity {
            type Internal = Arc<campfire::CampfireBlockEntity>;
        }
        impl FromResource for plugin::block_entity::ChestBlockEntity {
            type Internal = Arc<chest::ChestBlockEntity>;
        }
        impl FromResource for plugin::block_entity::ChiseledBookshelfBlockEntity {
            type Internal = Arc<chiseled_bookshelf::ChiseledBookshelfBlockEntity>;
        }
        impl FromResource for plugin::block_entity::CommandBlockEntity {
            type Internal = Arc<command_block::CommandBlockEntity>;
        }
        impl FromResource for plugin::block_entity::ComparatorBlockEntity {
            type Internal = Arc<comparator::ComparatorBlockEntity>;
        }
        impl FromResource for plugin::block_entity::ConduitBlockEntity {
            type Internal = Arc<conduit::ConduitBlockEntity>;
        }
        impl FromResource for plugin::block_entity::CopperGolemStatueBlockEntity {
            type Internal = Arc<copper_golem_statue::CopperGolemStatueBlockEntity>;
        }
        impl FromResource for plugin::block_entity::CrafterBlockEntity {
            type Internal = Arc<crafter::CrafterBlockEntity>;
        }
        impl FromResource for plugin::block_entity::CreakingHeartBlockEntity {
            type Internal = Arc<creaking_heart::CreakingHeartBlockEntity>;
        }
        impl FromResource for plugin::block_entity::DaylightDetectorBlockEntity {
            type Internal = Arc<daylight_detector::DaylightDetectorBlockEntity>;
        }
        impl FromResource for plugin::block_entity::DecoratedPotBlockEntity {
            type Internal = Arc<decorated_pot::DecoratedPotBlockEntity>;
        }
        impl FromResource for plugin::block_entity::DispenserBlockEntity {
            type Internal = Arc<dispenser::DispenserBlockEntity>;
        }
        impl FromResource for plugin::block_entity::DropperBlockEntity {
            type Internal = Arc<dropper::DropperBlockEntity>;
        }
        impl FromResource for plugin::block_entity::EnchantingTableBlockEntity {
            type Internal = Arc<enchanting_table::EnchantingTableBlockEntity>;
        }
        impl FromResource for plugin::block_entity::EnderChestBlockEntity {
            type Internal = Arc<ender_chest::EnderChestBlockEntity>;
        }
        impl FromResource for plugin::block_entity::EndGatewayBlockEntity {
            type Internal = Arc<end_gateway::EndGatewayBlockEntity>;
        }
        impl FromResource for plugin::block_entity::EndPortalBlockEntity {
            type Internal = Arc<end_portal::EndPortalBlockEntity>;
        }
        impl FromResource for plugin::block_entity::FurnaceBlockEntity {
            type Internal = Arc<furnace::FurnaceBlockEntity>;
        }
        impl FromResource for plugin::block_entity::HangingSignBlockEntity {
            type Internal = Arc<hanging_sign::HangingSignBlockEntity>;
        }
        impl FromResource for plugin::block_entity::HopperBlockEntity {
            type Internal = Arc<hopper::HopperBlockEntity>;
        }
        impl FromResource for plugin::block_entity::JigsawBlockEntity {
            type Internal = Arc<jigsaw_block::JigsawBlockEntity>;
        }
        impl FromResource for plugin::block_entity::JukeboxBlockEntity {
            type Internal = Arc<jukebox::JukeboxBlockEntity>;
        }
        impl FromResource for plugin::block_entity::LecternBlockEntity {
            type Internal = Arc<lectern::LecternBlockEntity>;
        }
        impl FromResource for plugin::block_entity::MapBlockEntity {
            type Internal = Arc<map::MapBlockEntity>;
        }
        impl FromResource for plugin::block_entity::MobSpawnerBlockEntity {
            type Internal = Arc<mob_spawner::MobSpawnerBlockEntity>;
        }
        impl FromResource for plugin::block_entity::PistonBlockEntity {
            type Internal = Arc<piston::PistonBlockEntity>;
        }
        impl FromResource for plugin::block_entity::PotentSulfurBlockEntity {
            type Internal = Arc<potent_sulfur::PotentSulfurBlockEntity>;
        }
        impl FromResource for plugin::block_entity::SculkCatalystBlockEntity {
            type Internal = Arc<sculk_catalyst::SculkCatalystBlockEntity>;
        }
        impl FromResource for plugin::block_entity::SculkSensorBlockEntity {
            type Internal = Arc<sculk_sensor::SculkSensorBlockEntity>;
        }
        impl FromResource for plugin::block_entity::SculkShriekerBlockEntity {
            type Internal = Arc<sculk_shrieker::SculkShriekerBlockEntity>;
        }
        impl FromResource for plugin::block_entity::ShelfBlockEntity {
            type Internal = Arc<shelf::ShelfBlockEntity>;
        }
        impl FromResource for plugin::block_entity::ShulkerBoxBlockEntity {
            type Internal = Arc<shulker_box::ShulkerBoxBlockEntity>;
        }
        impl FromResource for plugin::block_entity::SignBlockEntity {
            type Internal = Arc<sign::SignBlockEntity>;
        }
        impl FromResource for plugin::block_entity::SkullBlockEntity {
            type Internal = Arc<skull::SkullBlockEntity>;
        }
        impl FromResource for plugin::block_entity::SmokerBlockEntity {
            type Internal = Arc<smoker::SmokerBlockEntity>;
        }
        impl FromResource for plugin::block_entity::StructureBlockBlockEntity {
            type Internal = Arc<structure_block::StructureBlockBlockEntity>;
        }
        impl FromResource for plugin::block_entity::TestBlockBlockEntity {
            type Internal = Arc<test_block::TestBlockBlockEntity>;
        }
        impl FromResource for plugin::block_entity::TestInstanceBlockBlockEntity {
            type Internal = Arc<test_instance_block::TestInstanceBlockBlockEntity>;
        }
        impl FromResource for plugin::block_entity::TrappedChestBlockEntity {
            type Internal = Arc<trapped_chest::TrappedChestBlockEntity>;
        }
        impl FromResource for plugin::block_entity::TrialSpawnerBlockEntity {
            type Internal = Arc<trial_spawner::TrialSpawnerBlockEntity>;
        }
        impl FromResource for plugin::block_entity::VaultBlockEntity {
            type Internal = Arc<vault::VaultBlockEntity>;
        }
        impl FromResource for plugin::block_entity::ContainerBlockEntity {
            type Internal = ContainerBlockEntity;
        }
    }

    impl FromResource for plugin::inventory::Inventory {
        type Internal = InventoryProvider;
    }
    impl FromResource for plugin::inventory::PlayerInventory {
        type Internal = Arc<Player>;
    }
    impl FromResource for plugin::entity::LivingEntity {
        type Internal = Arc<dyn EntityBase>;
    }
    impl FromResource for plugin::entity::Mob {
        type Internal = Arc<dyn EntityBase>;
    }

    impl FromResource for plugin::display::DisplayEntity {
        type Internal = Arc<dyn EntityBase>;
    }
    impl FromResource for plugin::display::BlockDisplayEntity {
        type Internal = Arc<pumpkin_core::entity::decoration::display::BlockDisplayEntity>;
    }
    impl FromResource for plugin::display::ItemDisplayEntity {
        type Internal = Arc<pumpkin_core::entity::decoration::display::ItemDisplayEntity>;
    }
    impl FromResource for plugin::display::TextDisplayEntity {
        type Internal = Arc<pumpkin_core::entity::decoration::display::TextDisplayEntity>;
    }
    impl FromResource for plugin::display::InteractionEntity {
        type Internal = Arc<pumpkin_core::entity::interaction::InteractionEntity>;
    }

    impl FromResource for plugin::world::ChunkBuffer {
        type Internal = ChunkBuffer;
    }

    impl FromResource for plugin::event::Event {
        type Internal = Option<QueuedEvent>;
    }
}

impl pumpkin::plugin::java_packets::Host for PluginHostState {}
impl pumpkin::plugin::bedrock_packets::Host for PluginHostState {}
impl pumpkin::plugin::data_components::Host for PluginHostState {}
impl pumpkin::plugin::enchantments::Host for PluginHostState {}
impl pumpkin::plugin::biomes::Host for PluginHostState {}
impl pumpkin::plugin::attributes::Host for PluginHostState {}
impl pumpkin::plugin::advancement::Host for PluginHostState {}
impl pumpkin::plugin::damage_types::Host for PluginHostState {}
impl pumpkin::plugin::screens::Host for PluginHostState {}
impl pumpkin::plugin::statistics::Host for PluginHostState {}
impl pumpkin::plugin::game_rules::Host for PluginHostState {}
impl pumpkin::plugin::game_events::Host for PluginHostState {}
impl pumpkin::plugin::potions::Host for PluginHostState {}
impl pumpkin::plugin::entity_statuses::Host for PluginHostState {}
impl pumpkin::plugin::metadata::Host for PluginHostState {}

pub fn add_to_linker(linker: &mut Linker<PluginHostState>) -> wasmtime::Result<()> {
    bindings::Plugin::add_to_linker::<_, HasSelf<_>>(linker, |state: &mut PluginHostState| state)?;
    v0_2::add_to_linker(linker)?;
    Ok(())
}

/// Loads a native (`cdylib`) WIT plugin library and allocates its backing Wasmtime `Store`.
///
/// The caller must start the returned `Store`, attach a
/// [`pumpkin_native_wit::ConcurrentStoreRunner`] via [`Plugin::attach_concurrent_store`], and then
/// invoke [`Plugin::call_init_plugin`] and [`Plugin::call_get_metadata`].
pub fn load_native_plugin(
    engine: &Engine,
    path: &Path,
    version: ApiVersion,
) -> Result<(Plugin, Store<PluginHostState>), PluginInitError> {
    let store = Store::new(engine, PluginHostState::new());
    let plugin = match version {
        // SAFETY: Native WIT shared libraries are explicitly placed in the server's `plugins/`
        // directory by the server operator and validated against the host WIT world metadata.
        ApiVersion::V0_3 => unsafe { bindings::native::Plugin::new(path) }
            .map(|plugin| Plugin::Native(Arc::new(plugin), OnceLock::new())),
        // SAFETY: as above.
        ApiVersion::V0_2 => unsafe { bindings::v0_2::native::Plugin::new(path) }
            .map(|plugin| Plugin::NativeV0_2(Arc::new(plugin))),
    }
    .map_err(PluginInitError::InstantiationFailed)?;
    Ok((plugin, store))
}

pub async fn init_plugin(
    engine: &Engine,
    instance_pre: &InstancePre<PluginHostState>,
    version: ApiVersion,
    legacy_sync_reentry: &LegacySyncReentry,
    cache_dir: &std::path::Path,
) -> Result<(Plugin, Store<PluginHostState>, PluginMetadata), PluginInitError> {
    let mut store = Store::new(
        engine,
        PluginHostState {
            cache_dir: Some(cache_dir.to_owned()),
            ..PluginHostState::new()
        },
    );
    store.limiter(|state| &mut state.limits);
    let (plugin, metadata) = match version {
        // Constructs the `plugin` resource the component is loaded as, then reads its metadata
        ApiVersion::V0_3 => {
            let pre = bindings::PluginPre::new(instance_pre.clone())
                .map_err(PluginInitError::ApiMismatch)?;
            let plugin = legacy_sync_reentry
                .scope_bootstrap(pre.instantiate_async(&mut store))
                .await
                .map_err(PluginInitError::InstantiationFailed)?;
            let instance = plugin.pumpkin_plugin_plugin_instance();
            let main = store
                .run_concurrent(async |accessor| {
                    legacy_sync_reentry
                        .scope_bootstrap(instance.plugin().call_constructor(accessor))
                        .await
                })
                .await
                .map_err(PluginInitError::CallInitPluginFailed)?
                .map_err(PluginInitError::CallInitPluginFailed)?;
            // Read before any plugin code can register a handler, see `Plugin::pipe_handlers`.
            store
                .run_concurrent(async |accessor| {
                    legacy_sync_reentry
                        .scope_bootstrap(async {
                            let reader = instance.plugin().call_handlers(accessor, main).await?;
                            accessor.with(|mut access| {
                                reader.pipe(&mut access, WasmHandlerConsumer { owner: None })
                            })
                        })
                        .await
                })
                .await
                .map_err(PluginInitError::CallInitPluginFailed)?
                .map_err(PluginInitError::CallInitPluginFailed)?;
            let metadata = store
                .run_concurrent(async |accessor| {
                    legacy_sync_reentry
                        .scope_bootstrap(instance.plugin().call_metadata(accessor, main))
                        .await
                })
                .await
                .map_err(PluginInitError::CallGetMetadataFailed)?
                .map_err(PluginInitError::CallGetMetadataFailed)?;
            (
                Plugin::Wasm(Box::new(plugin), main),
                plugin_metadata!(metadata),
            )
        }
        // Calls the `init-plugin` and `get-metadata` exports
        ApiVersion::V0_2 => {
            let pre = bindings::v0_2::PluginPre::new(instance_pre.clone())
                .map_err(PluginInitError::ApiMismatch)?;
            let plugin = legacy_sync_reentry
                .scope_bootstrap(pre.instantiate_async(&mut store))
                .await
                .map_err(PluginInitError::InstantiationFailed)?;
            store
                .run_concurrent(async |accessor| {
                    legacy_sync_reentry
                        .scope_bootstrap(plugin.call_init_plugin(accessor))
                        .await
                })
                .await
                .map_err(PluginInitError::CallInitPluginFailed)?
                .map_err(PluginInitError::CallInitPluginFailed)?;
            let metadata = store
                .run_concurrent(async |accessor| {
                    legacy_sync_reentry
                        .scope_bootstrap(
                            plugin.pumpkin_plugin_metadata().call_get_metadata(accessor),
                        )
                        .await
                })
                .await
                .map_err(PluginInitError::CallGetMetadataFailed)?
                .map_err(PluginInitError::CallGetMetadataFailed)?;
            (
                Plugin::WasmV0_2(Box::new(plugin)),
                plugin_metadata!(metadata),
            )
        }
    };

    store
        .data_mut()
        .permissions
        .clone_from(&metadata.permissions);

    Ok((plugin, store, metadata))
}

#[cfg(test)]
mod tests {
    use super::WasmPluginLoader;
    use crate::generated_packets::{clientbound_java_any_to_wit, serialize_java_packet};
    use crate::pumpkin::plugin::java_packets::{CSetBlockDestroyStage, ClientboundPacket};
    use pumpkin_core::plugin::loader::PluginLoader;
    use pumpkin_protocol::VarInt;
    use pumpkin_protocol::java::client::play::CSetBlockDestroyStage as ProtocolCSetBlockDestroyStage;
    use pumpkin_util::math::position::BlockPos;
    use pumpkin_util::version::JavaMinecraftVersion;

    #[test]
    fn serializes_destroy_stage() {
        for destroy_stage in -1..=9 {
            let packet = ClientboundPacket::CSetBlockDestroyStage(CSetBlockDestroyStage {
                entity_id: 1,
                location: (0, 64, 0),
                destroy_stage,
            });

            let bytes = serialize_java_packet(&packet, JavaMinecraftVersion::V_26_4);
            assert_eq!(
                bytes.as_ref().and_then(|bytes| bytes.last()),
                Some(&(destroy_stage as u8))
            );
        }
    }

    #[test]
    fn converts_negative_destroy_stage_to_wit() {
        let packet = ProtocolCSetBlockDestroyStage {
            entity_id: VarInt(1),
            location: BlockPos::new(0, 64, 0),
            destroy_stage: -1,
        };

        assert!(matches!(
            clientbound_java_any_to_wit(&packet),
            Some(ClientboundPacket::CSetBlockDestroyStage(
                CSetBlockDestroyStage {
                    destroy_stage: -1,
                    ..
                }
            ))
        ));
    }

    #[test]
    fn native_wit_loader_ignores_wasm_and_non_wit_shared_libraries() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wasm_path = dir.path().join("demo.wasm");
        std::fs::write(&wasm_path, b"not a wasm component").expect("write wasm");

        let native_ext = if cfg!(target_os = "windows") {
            "dll"
        } else if cfg!(target_os = "macos") {
            "dylib"
        } else {
            "so"
        };
        let non_wit_lib = dir.path().join(format!("legacy.{native_ext}"));
        std::fs::write(&non_wit_lib, b"not an elf/pe/macho library").expect("write dummy lib");

        let wasm_loader = WasmPluginLoader::new(false);
        let native_wit_loader = wasm_loader.native_wit_loader();

        assert!(wasm_loader.can_load(&wasm_path));
        assert!(!wasm_loader.can_load(&non_wit_lib));
        assert!(!native_wit_loader.can_load(&wasm_path));
        assert!(!native_wit_loader.can_load(&non_wit_lib));
    }
}
