#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::significant_drop_in_scrutinee)]
// Generated api_host.rs helpers and event macros
#![allow(
    unused_labels,
    deprecated,
    clippy::match_same_arms,
    clippy::redundant_closure,
    clippy::useless_conversion
)]

use std::{any::Any, path::Path, sync::Arc};

use runtime::PluginRuntime;
use tracing::warn;

use crate::{
    concurrent_store::{GuestScope, ReentryPolicy, TokioSpawner},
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
        },
    },
    server::Server,
};

use crate::bindings::PluginPre;
pub use crate::bindings::pumpkin;

use wasmtime::component::{Accessor, HasSelf, InstancePre, Linker, Resource};
use wasmtime::{Engine, Store};

pub mod args;
mod bindings;
pub mod commands;
pub mod common;
pub mod concurrent_store;
pub mod context;
pub mod enchantment;
pub mod entity;
pub mod events;
pub mod gametest;
pub mod generated_packets;
pub mod item_stack;
pub mod living_entity;
pub use pumpkin_plugin_host::logging;
pub mod mob;
pub mod ownership;
pub mod player;
pub mod plugin;
mod runtime;
pub mod scheduler;
pub mod signature;
pub mod state;
pub mod uuid;
pub mod world;
pub mod worldgen_worker;

include!(concat!(env!("OUT_DIR"), "/api_host.rs"));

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
            runtime::handle_ipc_message(&self.0, &sender_own, &message_own)
                .await
                .map_err(|err| err.to_string())
                .flatten()
        })
    }
}

pub struct WasmPluginLoader {
    verify_signatures: bool,
    reentry_policy: ReentryPolicy,
    task_scheduler: Arc<TaskScheduler>,
}

impl WasmPluginLoader {
    #[must_use]
    pub fn new(verify_signatures: bool) -> Self {
        Self::with_reentry(verify_signatures, ReentryPolicy::new())
    }

    /// Allows unrelated WIT v0.2 calls to progress while a call waits for a region.
    #[must_use]
    pub fn new_for_regions(verify_signatures: bool) -> Self {
        Self::with_reentry(verify_signatures, ReentryPolicy::concurrent())
    }

    fn with_reentry(verify_signatures: bool, reentry_policy: ReentryPolicy) -> Self {
        if !verify_signatures {
            warn!(
                "Plugin signature verification is disabled. Only do this if you fully trust your plugins and their sources, because unsigned or tampered WASM plugins will be loaded without verification."
            );
        }
        Self {
            verify_signatures,
            reentry_policy,
            task_scheduler: Arc::new(TaskScheduler::new()),
        }
    }

    /// Creates a [`NativeWitPluginLoader`] sharing the same cross-plugin reentry policy.
    #[must_use]
    pub fn native_wit_loader(&self) -> NativeWitPluginLoader {
        NativeWitPluginLoader {
            reentry_policy: self.reentry_policy.clone(),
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
    reentry_policy: ReentryPolicy,
    task_scheduler: Arc<TaskScheduler>,
}

fn is_native_library_path(path: &Path) -> bool {
    let ext = path.extension().unwrap_or_default();
    if cfg!(target_os = "windows") {
        ext.eq_ignore_ascii_case("dll")
    } else if cfg!(target_os = "macos") {
        ext.eq_ignore_ascii_case("dylib")
    } else {
        ext.eq_ignore_ascii_case("so")
    }
}

impl PluginLoader for NativeWitPluginLoader {
    fn supports_region_ownership(&self) -> bool {
        self.reentry_policy.is_concurrent()
    }

    fn load<'a>(&'a self, path: &'a Path) -> PluginLoadFuture<'a> {
        Box::pin(async {
            let path = path.to_owned();
            let spawner = Arc::new(TokioSpawner::new(tokio::runtime::Handle::current()));
            let (plugin, metadata) = runtime::init_native_plugin(
                &path,
                &self.reentry_policy,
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
    fn supports_region_ownership(&self) -> bool {
        self.reentry_policy.is_concurrent()
    }

    fn load<'a>(&'a self, path: &'a Path) -> PluginLoadFuture<'a> {
        Box::pin(async {
            let path = path.to_owned();

            let spawner = Arc::new(TokioSpawner::new(tokio::runtime::Handle::current()));
            let runtime = PluginRuntime::new(
                &path,
                self.reentry_policy.clone(),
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

/// A plugin instance backed either by a Wasmtime component or a native (`cdylib`) WIT library.
pub enum Plugin {
    Wasm(Box<bindings::Plugin>),
    Native(Arc<bindings::native::Plugin>),
}

impl Plugin {
    #[must_use]
    pub const fn is_native(&self) -> bool {
        matches!(self, Self::Native(_))
    }

    #[must_use]
    pub fn native_library(&self) -> Option<Arc<pumpkin_native_wit::libloading::Library>> {
        match self {
            Self::Wasm(_) => None,
            Self::Native(plugin) => Some(plugin.library()),
        }
    }

    pub fn attach_concurrent_store(
        &self,
        runner: Arc<dyn pumpkin_native_wit::ConcurrentStoreRunner<PluginHostState>>,
    ) {
        if let Self::Native(plugin) = self {
            plugin.attach_concurrent_store(runner);
        }
    }

    pub async fn call_init_plugin(
        &self,
        guest: &mut GuestScope<'_, PluginHostState>,
    ) -> wasmtime::Result<()> {
        match self {
            Self::Wasm(plugin) => guest.call(plugin.func_init_plugin(), ()).await,
            Self::Native(plugin) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || plugin.call_init_plugin())
                    .await
            }
        }
    }

    pub async fn call_get_metadata(
        &self,
        guest: &mut GuestScope<'_, PluginHostState>,
    ) -> wasmtime::Result<PluginMetadata> {
        let metadata = match self {
            Self::Wasm(plugin) => {
                guest
                    .call(plugin.pumpkin_plugin_metadata().func_get_metadata(), ())
                    .await?
                    .0
            }
            Self::Native(plugin) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || plugin.call_get_metadata())
                    .await?
            }
        };
        let metadata = PluginMetadata {
            name: metadata.name,
            version: metadata.version,
            authors: metadata.authors,
            description: metadata.description,
            dependencies: metadata.dependencies,
            permissions: metadata.permissions,
        };
        if !metadata.has_valid_name() {
            return Err(PluginInitError::InvalidPluginName(metadata.name).into());
        }
        Ok(metadata)
    }

    pub async fn call_on_load(
        &self,
        guest: &mut GuestScope<'_, PluginHostState>,
        context: Resource<pumpkin::plugin::context::Context>,
    ) -> wasmtime::Result<Result<(), String>> {
        match self {
            Self::Wasm(plugin) => guest
                .call(plugin.func_on_load(), (context,))
                .await
                .map(|(result,)| result),
            Self::Native(plugin) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || plugin.call_on_load(context))
                    .await
            }
        }
    }

    pub async fn call_on_unload(
        &self,
        guest: &mut GuestScope<'_, PluginHostState>,
        context: Resource<pumpkin::plugin::context::Context>,
    ) -> wasmtime::Result<Result<(), String>> {
        match self {
            Self::Wasm(plugin) => guest
                .call(plugin.func_on_unload(), (context,))
                .await
                .map(|(result,)| result),
            Self::Native(plugin) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || plugin.call_on_unload(context))
                    .await
            }
        }
    }

    pub async fn call_handle_ipc_message(
        &self,
        guest: &mut GuestScope<'_, PluginHostState>,
        sender: String,
        message: Vec<u8>,
    ) -> wasmtime::Result<Result<Vec<u8>, String>> {
        match self {
            Self::Wasm(plugin) => {
                let function = *plugin.func_handle_ipc_message().func();
                guest
                    .call_func::<(String, Vec<u8>), (Result<Vec<u8>, String>,)>(
                        function,
                        (sender, message),
                    )
                    .await
                    .map(|(result,)| result)
            }
            Self::Native(plugin) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || {
                        plugin.call_handle_ipc_message(&sender, &message)
                    })
                    .await
            }
        }
    }

    pub async fn call_handle_task(
        &self,
        guest: &mut GuestScope<'_, PluginHostState>,
        handler_id: u32,
        server: Resource<pumpkin::plugin::server::Server>,
    ) -> wasmtime::Result<()> {
        match self {
            Self::Wasm(plugin) => {
                guest
                    .call(plugin.func_handle_task(), (handler_id, server))
                    .await
            }
            Self::Native(plugin) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || plugin.call_handle_task(handler_id, server))
                    .await
            }
        }
    }

    pub async fn call_handle_event(
        &self,
        guest: &mut GuestScope<'_, PluginHostState>,
        handler_id: u32,
        server: Resource<pumpkin::plugin::server::Server>,
        event: Resource<pumpkin::plugin::event::Event>,
    ) -> wasmtime::Result<()> {
        match self {
            Self::Wasm(plugin) => {
                let function = *plugin.func_handle_event().func();
                guest
                    .call_func::<(
                        u32,
                        Resource<pumpkin::plugin::server::Server>,
                        Resource<pumpkin::plugin::event::Event>,
                    ), ()>(function, (handler_id, server, event))
                    .await
            }
            Self::Native(plugin) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || {
                        plugin.call_handle_event(handler_id, server, event)
                    })
                    .await
            }
        }
    }

    pub async fn call_handle_command(
        &self,
        guest: &mut GuestScope<'_, PluginHostState>,
        handler_id: u32,
        sender: Resource<pumpkin::plugin::command::CommandSender>,
        server: Resource<pumpkin::plugin::server::Server>,
        args: Resource<pumpkin::plugin::command::ConsumedArgs>,
    ) -> wasmtime::Result<Result<i32, pumpkin::plugin::command::CommandError>> {
        match self {
            Self::Wasm(plugin) => guest
                .call(
                    plugin.func_handle_command(),
                    (handler_id, sender, server, args),
                )
                .await
                .map(|(result,)| result),
            Self::Native(plugin) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || {
                        plugin.call_handle_command(handler_id, sender, server, args)
                    })
                    .await
            }
        }
    }

    pub async fn call_handle_command_suggestion(
        &self,
        guest: &mut GuestScope<'_, PluginHostState>,
        handler_id: u32,
        sender: Resource<pumpkin::plugin::command::CommandSender>,
        server: Resource<pumpkin::plugin::server::Server>,
        request: pumpkin::plugin::command::SuggestionRequest,
    ) -> wasmtime::Result<pumpkin::plugin::command::CommandSuggestions> {
        match self {
            Self::Wasm(plugin) => guest
                .call(
                    plugin.func_handle_command_suggestion(),
                    (handler_id, sender, server, request),
                )
                .await
                .map(|(result,)| result),
            Self::Native(plugin) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || {
                        plugin.call_handle_command_suggestion(handler_id, sender, server, &request)
                    })
                    .await
            }
        }
    }

    pub async fn call_handle_ai_goal_start(
        &self,
        guest: &mut GuestScope<'_, PluginHostState>,
        goal_id: u32,
        server: Resource<pumpkin::plugin::server::Server>,
        entity: Resource<pumpkin::plugin::world::Entity>,
    ) -> wasmtime::Result<()> {
        match self {
            Self::Wasm(plugin) => {
                guest
                    .call(
                        plugin.func_handle_ai_goal_start(),
                        (goal_id, server, entity),
                    )
                    .await
            }
            Self::Native(plugin) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || {
                        plugin.call_handle_ai_goal_start(goal_id, server, entity)
                    })
                    .await
            }
        }
    }

    pub async fn call_handle_ai_goal_tick(
        &self,
        guest: &mut GuestScope<'_, PluginHostState>,
        goal_id: u32,
        server: Resource<pumpkin::plugin::server::Server>,
        entity: Resource<pumpkin::plugin::world::Entity>,
    ) -> wasmtime::Result<()> {
        match self {
            Self::Wasm(plugin) => {
                guest
                    .call(plugin.func_handle_ai_goal_tick(), (goal_id, server, entity))
                    .await
            }
            Self::Native(plugin) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || {
                        plugin.call_handle_ai_goal_tick(goal_id, server, entity)
                    })
                    .await
            }
        }
    }

    pub async fn call_handle_ai_goal_stop(
        &self,
        guest: &mut GuestScope<'_, PluginHostState>,
        goal_id: u32,
        server: Resource<pumpkin::plugin::server::Server>,
        entity: Resource<pumpkin::plugin::world::Entity>,
    ) -> wasmtime::Result<()> {
        match self {
            Self::Wasm(plugin) => {
                guest
                    .call(plugin.func_handle_ai_goal_stop(), (goal_id, server, entity))
                    .await
            }
            Self::Native(plugin) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || {
                        plugin.call_handle_ai_goal_stop(goal_id, server, entity)
                    })
                    .await
            }
        }
    }

    pub async fn call_handle_generate_phase(
        &self,
        guest: &mut GuestScope<'_, PluginHostState>,
        generator_id: u32,
        phase: pumpkin::plugin::world::GenerationPhase,
        buffer: Resource<pumpkin::plugin::world::ChunkBuffer>,
    ) -> wasmtime::Result<()> {
        match self {
            Self::Wasm(plugin) => {
                guest
                    .call(
                        plugin.func_handle_generate_phase(),
                        (generator_id, phase, buffer),
                    )
                    .await
            }
            Self::Native(plugin) => {
                let plugin = Arc::clone(plugin);
                guest
                    .call_native_concurrent(move || {
                        plugin.call_handle_generate_phase(generator_id, phase, buffer)
                    })
                    .await
            }
        }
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

/// Runs synchronous server work on Tokio's blocking pool without holding a Store borrow.
///
/// Callbacks remain part of the calling plugin operation. Its reentry depth is checked
/// before the work is spawned.
///
/// Packet sends can synchronously invoke plugin handlers. Clone inputs through the accessor
///
/// first, then use this bridge so the Store is available to those callbacks. Any region
/// locks stay held until the blocking operation finishes, even if its caller is cancelled.
pub(crate) async fn run_blocking<R: Send + 'static>(
    accessor: &Accessor<PluginHostState, HasSelf<PluginHostState>>,
    operation: impl FnOnce() -> R + Send + 'static,
) -> wasmtime::Result<R> {
    active_plugin(accessor)?
        .store
        .spawn_blocking_in_active_context(operation)
        .await
}

/// Restores the calling plugin operation and its region access while awaiting host work.
///
/// Use this when the operation can call plugins so callbacks keep the same operation identity.
///
/// The reentry depth is checked before the future is polled.
/// Region context is restored for each poll, so a worker change cannot lose or inherit
/// another invocation's ownership.
pub(crate) async fn in_active_context<R>(
    accessor: &Accessor<PluginHostState, HasSelf<PluginHostState>>,
    future: impl std::future::Future<Output = R>,
) -> wasmtime::Result<R> {
    // `init_plugin` and `get_metadata` run before the instance is attached, outside any chain.
    if accessor.with(|mut host| host.get().plugin.is_none()) {
        return Ok(future.await);
    }
    // Keep a single copy of the host future across the nested plugin and region scopes.
    let future = std::pin::pin!(future);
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
    fn get_res_unchecked<T: FromResource>(
        &self,
        res: &Resource<T>,
    ) -> wasmtime::Result<T::Internal>
    where
        T::Internal: Clone;
    fn add_res<T: FromResource>(&self, item: T::Internal) -> wasmtime::Result<Resource<T>>;
}

impl AccessorExt for Accessor<PluginHostState, HasSelf<PluginHostState>> {
    fn get_res<T: FromResource>(&self, res: &Resource<T>) -> wasmtime::Result<T::Internal>
    where
        T::Internal: Clone,
    {
        self.with(|mut host| host.get().get(res).cloned())
    }

    fn get_res_unchecked<T: FromResource>(&self, res: &Resource<T>) -> wasmtime::Result<T::Internal>
    where
        T::Internal: Clone,
    {
        self.with(|mut host| host.get().get_unchecked(res).cloned())
    }

    fn add_res<T: FromResource>(&self, item: T::Internal) -> wasmtime::Result<Resource<T>> {
        self.with(|mut host| host.get().add(item))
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

mod resource_with {
    use super::pumpkin::plugin;
    use crate::state::FromResource;
    use pumpkin_core::plugin::QueuedEvent;

    impl FromResource for plugin::event::Event {
        type Internal = Option<QueuedEvent>;
    }
}

pub fn add_to_linker(linker: &mut Linker<PluginHostState>) -> wasmtime::Result<()> {
    bindings::Plugin::add_to_linker::<_, HasSelf<_>>(linker, |state: &mut PluginHostState| state)?;
    Ok(())
}

pub fn prepare_plugin(
    instance_pre: &InstancePre<PluginHostState>,
) -> wasmtime::Result<PluginPre<PluginHostState>> {
    PluginPre::new(instance_pre.clone())
}

/// Loads a native (`cdylib`) WIT plugin library and allocates its backing Wasmtime `Store`.
///
/// The caller must start the returned `Store`, attach a
/// [`pumpkin_native_wit::ConcurrentStoreRunner`] via [`Plugin::attach_concurrent_store`], and then
/// invoke [`Plugin::call_init_plugin`] and [`Plugin::call_get_metadata`].
pub fn load_native_plugin(
    engine: &Engine,
    path: &Path,
) -> Result<(Plugin, Store<PluginHostState>), PluginInitError> {
    let store = Store::new(engine, PluginHostState::new());
    // SAFETY: Native WIT shared libraries are explicitly placed in the server's `plugins/`
    // directory by the server operator and validated against the host WIT world metadata.
    let plugin = unsafe { bindings::native::Plugin::new(path) }
        .map_err(PluginInitError::InstantiationFailed)?;
    Ok((Plugin::Native(Arc::new(plugin)), store))
}

pub async fn init_plugin(
    engine: &Engine,
    plugin_pre: PluginPre<PluginHostState>,
    reentry_policy: &ReentryPolicy,
    cache_dir: &std::path::Path,
) -> Result<(Plugin, Store<PluginHostState>, PluginMetadata), PluginInitError> {
    let mut state = PluginHostState::new();
    state.cache_dir = Some(cache_dir.to_owned());
    let mut store = Store::new(engine, state);
    store.limiter(|state| &mut state.limits);
    let plugin = reentry_policy
        .scope_bootstrap(plugin_pre.instantiate_async(&mut store))
        .await
        .map_err(PluginInitError::InstantiationFailed)?;

    store
        .run_concurrent(async |accessor| {
            reentry_policy
                .scope_bootstrap(plugin.call_init_plugin(accessor))
                .await
        })
        .await
        .map_err(PluginInitError::CallInitPluginFailed)?
        .map_err(PluginInitError::CallInitPluginFailed)?;

    let metadata = store
        .run_concurrent(async |accessor| {
            reentry_policy
                .scope_bootstrap(plugin.pumpkin_plugin_metadata().call_get_metadata(accessor))
                .await
        })
        .await
        .map_err(PluginInitError::CallGetMetadataFailed)?
        .map_err(PluginInitError::CallGetMetadataFailed)?;

    let metadata = PluginMetadata {
        name: metadata.name,
        version: metadata.version,
        authors: metadata.authors,
        description: metadata.description,
        dependencies: metadata.dependencies,
        permissions: metadata.permissions,
    };
    if !metadata.has_valid_name() {
        return Err(PluginInitError::InvalidPluginName(metadata.name));
    }

    store
        .data_mut()
        .permissions
        .clone_from(&metadata.permissions);

    Ok((Plugin::Wasm(Box::new(plugin)), store, metadata))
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

    #[test]
    fn rejects_missing_particle_options() {
        use crate::pumpkin::plugin::java_packets::CParticle;
        use pumpkin_data::particle::Particle;

        let packet = ClientboundPacket::CParticle(CParticle {
            force_spawn: false,
            important: false,
            position: (0.0, 0.0, 0.0),
            offset: (0.0, 0.0, 0.0),
            max_speed: 0.0,
            particle_count: 1,
            particle_id: i32::from(Particle::Trail.to_id()),
            data: Vec::new(),
        });
        assert!(serialize_java_packet(&packet).is_none());
    }

    #[test]
    fn serializes_destroy_stage() {
        for destroy_stage in -1..=9 {
            let packet = ClientboundPacket::CSetBlockDestroyStage(CSetBlockDestroyStage {
                entity_id: 1,
                location: (0, 64, 0),
                destroy_stage,
            });

            let bytes = serialize_java_packet(&packet);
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
