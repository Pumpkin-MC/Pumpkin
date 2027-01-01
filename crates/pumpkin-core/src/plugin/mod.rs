use arc_swap::ArcSwap;
use futures::{FutureExt, future::join_all};
use loader::{HashedPluginData, LoaderError, PluginLoader, native::NativePluginLoader};
use pumpkin_config::PluginsConfig;
use pumpkin_scheduler::RegionContext;
use std::{
    any::Any,
    borrow::Cow,
    collections::{HashMap, HashSet},
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    pin::{Pin, pin},
    sync::{
        Arc, Mutex as SyncMutex, PoisonError, RwLock as SyncRwLock,
        atomic::{AtomicBool, AtomicU64},
    },
    thread::ThreadId,
    time::Duration,
};
use thiserror::Error;
use tokio::{
    sync::{Notify, OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock},
    task::JoinHandle,
};
use tracing::{error, info, warn};

pub mod api;
pub mod cache;
pub mod loader;
/// Constants for plugin permissions.
///
/// Plugins can request these permissions in their metadata to access specific
/// host features.
pub mod permissions;
mod reloading;
mod unload;

use unload::{UnloadGuard, release_library};

use crate::{
    LOGGER_IMPL,
    net::{bedrock::BedrockVersions, java::JavaVersions},
    server::Server,
};

tokio::task_local! {
    /// The plugin whose `on_load` runs on this task
    static INITIALIZING_PLUGIN: PluginKey;
    /// Manager id and token of each plugin whose `on_unload` runs on this task
    static UNLOADING_PLUGINS: Vec<(u64, u64)>;
}

/// A plugin and the manager that owns it, since managers can hold same-named plugins.
type PluginKey = (u64, String);

/// Gives every manager its own id.
static NEXT_MANAGER_ID: AtomicU64 = AtomicU64::new(0);

/// (waiting plugin, awaited plugin) for every `on_load` waiting on an initialization.
/// Shared by all managers, a cycle can run through more than one.
static INIT_WAITS: SyncMutex<Vec<(PluginKey, PluginKey)>> = SyncMutex::new(Vec::new());
pub use api::*;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Bump this whenever the public plugin API or any event layout changes in a way
/// that makes old binary plugins incompatible.
pub const PLUGIN_API_VERSION: u32 = 29;

const PLUGIN_DIR: &str = "./plugins";
// Older decisions were keyed by a declared name or a separate read of the path.
const PERMISSION_CACHE_DIR: &str = "permission_cache/loaded";

/// Access to an event whose handler can continue running after its caller stops waiting.
pub struct QueuedEvent(QueuedEventInner);

enum QueuedEventInner {
    ReadOnly(OwnedRwLockReadGuard<dyn EventSlot>),
    ReadWrite(OwnedRwLockWriteGuard<dyn EventSlot>),
}

impl QueuedEvent {
    /// Borrows a live event of the requested type for one synchronous host accessor.
    ///
    /// Returns `None` if the type differs or dispatch has reclaimed the payload.
    #[must_use]
    pub fn read<E: Payload + 'static>(&self) -> Option<&E> {
        match &self.0 {
            QueuedEventInner::ReadOnly(guard) => guard.payload()?.downcast_ref(),
            QueuedEventInner::ReadWrite(guard) => guard.payload()?.downcast_ref(),
        }
    }

    /// Borrows a live event for an edit by a blocking handler.
    ///
    /// Returns `None` for notifications, a type mismatch, or a reclaimed payload.
    #[must_use]
    pub fn write<E: Payload + 'static>(&mut self) -> Option<&mut E> {
        match &mut self.0 {
            QueuedEventInner::ReadOnly(_) => None,
            QueuedEventInner::ReadWrite(guard) => guard.payload_mut()?.downcast_mut(),
        }
    }
}

// The erased lock and typed lock both refer to the same allocation.
trait EventSlot: Send + Sync {
    fn payload(&self) -> Option<&dyn Payload>;
    fn payload_mut(&mut self) -> Option<&mut dyn Payload>;
}

impl<E: Payload + 'static> EventSlot for Option<E> {
    fn payload(&self) -> Option<&dyn Payload> {
        self.as_ref().map(|event| event as &dyn Payload)
    }

    fn payload_mut(&mut self) -> Option<&mut dyn Payload> {
        self.as_mut().map(|event| event as &mut dyn Payload)
    }
}

/// A trait for handling events dynamically.
///
/// This trait allows for handling events of any type that implements the `Event` trait.
pub trait DynEventHandler: Send + Sync {
    /// Asynchronously handles a dynamic event.
    ///
    /// # Arguments
    /// - `event`: A reference to the event to handle.
    fn handle_dyn<'a>(&'a self, server: &'a Arc<Server>, event: QueuedEvent) -> BoxFuture<'a, ()>;

    /// Checks if the event handler is blocking.
    ///
    /// # Returns
    /// A boolean indicating whether the handler is blocking.
    fn is_blocking(&self) -> bool;

    /// Retrieves the priority of the event handler.
    ///
    /// # Returns
    /// The priority of the event handler.
    fn get_priority(&self) -> &EventPriority;

    /// Returns the plugin that registered this handler, when applicable.
    fn source(&self) -> Option<&str> {
        None
    }
}

/// A trait for handling specific events.
///
/// These handlers are the non-blocking variant (ran concurrently), and
/// are given read-only access to the event (conforming to the `Event` trait).
pub trait EventRoHandler<E: Payload>: Send + Sync {
    /// Asynchronously handles an event of type `E`.
    ///
    /// # Arguments
    /// - `event`: A reference to the event to handle.
    fn handle<'a>(&'a self, _server: &'a Arc<Server>, _event: &'a E) -> BoxFuture<'a, ()>;
}

/// A trait for handling specific events.
///
/// These handlers are the blocking variant (ran sequentially), and are allowed
/// to both read AND write the event (conforming to the `Event` trait).
pub trait EventRwHandler<E: Payload>: Send + Sync {
    /// Asynchronously handles a blocking event of type `E`.
    ///
    /// # Arguments
    /// - `event`: A mutable reference to the event to handle.
    fn handle<'a>(&'a self, _server: &'a Arc<Server>, _event: &'a mut E) -> BoxFuture<'a, ()>;
}

/// A struct representing a typed read-only/non-blocking event handler.
///
/// This struct holds a reference to an event handler, and its priority.
pub struct TypedEventRoHandler<E, H>
where
    E: Payload + 'static,
    H: EventRoHandler<E>,
{
    pub handler: Arc<H>,
    pub priority: EventPriority,
    pub source: Option<String>,
    pub _phantom: std::marker::PhantomData<E>,
}

impl<E, H> DynEventHandler for TypedEventRoHandler<E, H>
where
    E: Payload + 'static,
    H: EventRoHandler<E>,
{
    /// Asynchronously handles a dynamic event.
    fn handle_dyn<'a>(&'a self, server: &'a Arc<Server>, event: QueuedEvent) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let Some(payload) = event.read::<E>() else {
                tracing::error!(
                    "A handler for `{}` failed. Unable to read access to event. Skipped.",
                    E::get_name_static()
                );
                return;
            };

            self.handler.handle(server, payload).await;
        })
    }

    /// Checks if the handler is blocking.
    fn is_blocking(&self) -> bool {
        false
    }

    /// Retrieves the priority of the handler.
    fn get_priority(&self) -> &EventPriority {
        &self.priority
    }

    fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }
}

/// A struct representing a typed read-write/blocking event handler.
///
/// This struct holds a reference to an event handler, and its priority.
pub struct TypedEventRwHandler<E, H>
where
    E: Payload + 'static,
    H: EventRwHandler<E>,
{
    pub handler: Arc<H>,
    pub priority: EventPriority,
    pub source: Option<String>,
    pub _phantom: std::marker::PhantomData<E>,
}

impl<E, H> DynEventHandler for TypedEventRwHandler<E, H>
where
    E: Payload + 'static,
    H: EventRwHandler<E>,
{
    /// Asynchronously handles a dynamic event.
    fn handle_dyn<'a>(
        &'a self,
        server: &'a Arc<Server>,
        mut event: QueuedEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let Some(payload) = event.write::<E>() else {
                tracing::error!(
                    "A handler for `{}` failed. Unable to get write access to event. Skipped.",
                    E::get_name_static()
                );
                return;
            };

            self.handler.handle(server, payload).await;
        })
    }

    /// Checks if the handler is blocking.
    fn is_blocking(&self) -> bool {
        true
    }

    /// Retrieves the priority of the handler.
    fn get_priority(&self) -> &EventPriority {
        &self.priority
    }

    fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }
}

/// A type alias for a map of event handlers, where the key is a static string
/// and the value is a vector of dynamic event handlers.
pub type HandlerMap = HashMap<&'static str, Vec<Arc<dyn DynEventHandler>>>;

/// Plugin loading state
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginState {
    Loading,
    Loaded,
    Failed(String),
}

/// State of a plugin file the manager knows about, running or not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginStatus {
    Active,
    Loading,
    /// Unloaded on request
    Unloaded,
    /// Turned off in the configuration
    Disabled,
    /// Unsigned while `allow_unsigned` is off
    Unsigned,
    PermissionDenied,
    /// Loader or initialization error
    Failed(String),
    /// No loader accepts the file
    NoLoader,
}

impl PluginStatus {
    #[must_use]
    pub const fn is_active(&self) -> bool {
        matches!(self, Self::Active)
    }
}

impl std::fmt::Display for PluginStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Active => f.write_str("Active"),
            Self::Loading => f.write_str("Loading"),
            Self::Unloaded => f.write_str("Unloaded"),
            Self::Disabled => f.write_str("Disabled in the server configuration"),
            Self::Unsigned => {
                f.write_str("Unsigned or invalid signature, and allow_unsigned is off")
            }
            Self::PermissionDenied => f.write_str("Permission request denied"),
            Self::Failed(error) => write!(f, "Failed: {error}"),
            Self::NoLoader => f.write_str("No plugin loader accepts this file"),
        }
    }
}

/// A plugin file, running or not.
#[derive(Debug, Clone)]
pub struct PluginEntry {
    /// `None` when the file never got far enough to name itself
    pub metadata: Option<PluginMetadata>,
    pub path: PathBuf,
    pub status: PluginStatus,
    /// False while the loader holds it and cannot release it at runtime
    pub can_unload: bool,
}

impl PluginEntry {
    /// The plugin name, or the file name when it never named itself.
    #[must_use]
    pub fn name(&self) -> Cow<'_, str> {
        self.metadata.as_ref().map_or_else(
            || self.path.file_name().unwrap_or_default().to_string_lossy(),
            |metadata| Cow::Borrowed(metadata.name.as_str()),
        )
    }
}

/// Keeps the first, richer record when a later source names the same file again.
///
/// Another file declaring a known name stays listed.
fn push_unless_known(entries: &mut Vec<PluginEntry>, entry: PluginEntry) {
    if !entries
        .iter()
        .any(|known| known.name() == entry.name() && same_file(&known.path, &entry.path))
    {
        entries.push(entry);
    }
}

/// Equal paths, or two spellings of one file.
fn same_file(a: &Path, b: &Path) -> bool {
    a == b || std::fs::canonicalize(a).is_ok_and(|a| std::fs::canonicalize(b).is_ok_and(|b| a == b))
}

/// Whether a file claims to be a plugin, by extension.
fn is_plugin_file(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        ["wasm", "so", "dll", "dylib"]
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    })
}

/// Server permission namespaces, never a plugin name.
const RESERVED_NAMESPACES: [&str; 2] = ["minecraft", "pumpkin"];

/// How long an unload waits for events still running the plugin's handlers.
const HANDLER_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
const HANDLER_DRAIN_POLL: Duration = Duration::from_millis(10);

/// A registered service and the plugin that registered it.
pub(crate) struct Service {
    pub(crate) owner: String,
    pub(crate) payload: Arc<dyn Payload>,
}

/// Services by name, plus replaced ones a holder may still use.
#[derive(Default)]
pub(crate) struct Services {
    active: HashMap<String, Service>,
    /// Off the map, still drained with their owner.
    replaced: Vec<Service>,
}

impl Services {
    pub(crate) fn insert(&mut self, name: String, service: Service) {
        // Only our count left: owner still loaded, safe to drop
        // TODO: a holder with only a `Weak` can upgrade between this check and the drop
        self.replaced
            .retain(|old| Arc::strong_count(&old.payload) > 1);
        // The same registration again retires nothing, its copy would never be pruned
        let same = self.active.get(&name).is_some_and(|old| {
            old.owner == service.owner && Arc::ptr_eq(&old.payload, &service.payload)
        });
        if let Some(old) = self.active.insert(name, service)
            && !same
        {
            self.replaced.push(old);
        }
    }

    pub(crate) fn get(&self, name: &str) -> Option<&Arc<dyn Payload>> {
        self.active.get(name).map(|service| &service.payload)
    }

    /// Takes every service `owner` registered, replaced ones included.
    fn take_owned(&mut self, owner: &str) -> Vec<Arc<dyn Payload>> {
        let mut taken = Vec::new();
        let mut take = |service: &Service| {
            let keep = service.owner != owner;
            // One handle per payload: a service under two names would count twice as in use
            if !keep && !taken.iter().any(|t| Arc::ptr_eq(t, &service.payload)) {
                taken.push(Arc::clone(&service.payload));
            }
            keep
        };
        self.active.retain(|_, service| take(service));
        self.replaced.retain(|service| take(service));
        taken
    }
}

/// A plugin loader and the plugin that registered it, `None` for the server's own.
struct RegisteredLoader {
    owner: Option<String>,
    loader: Arc<dyn PluginLoader>,
}

/// What adding a loader did with the plugin files waiting for one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoaderRetry {
    /// Added, and this many of those files loaded
    Loaded(usize),
    /// Added from an `on_load`: those files load in the background, their outcome is not known yet
    Pending,
    /// Not added: its plugin is unloading, or the loader is registered already
    Refused,
}

/// Keeps a plugin's library loaded for good. Its leftover work may run the loader's code too,
/// so the loader stays held and its owner's unload keeps that library.
fn keep_library(loader: &Arc<dyn PluginLoader>, loader_data: Box<dyn Any + Send + Sync>) {
    Box::leak(loader_data);
    std::mem::forget(Arc::clone(loader));
}

/// An `on_load` waiting on another plugin's initialization, for as long as the wait runs.
struct InitWait {
    edge: (PluginKey, PluginKey),
}

impl Drop for InitWait {
    fn drop(&mut self) {
        let mut waits = INIT_WAITS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(index) = waits.iter().position(|edge| *edge == self.edge) {
            waits.swap_remove(index);
        }
    }
}

/// Releases a plugin that was loaded but will not run.
async fn discard_loaded(
    instance: Arc<dyn Plugin>,
    loader: &Arc<dyn PluginLoader>,
    loader_data: Box<dyn Any + Send + Sync>,
) {
    // The instance's code lives in the library, so it goes first
    drop(instance);
    // Loader keeps the library, as `release_library` does. Its work may run the loader's
    // code too, so the loader stays held and its owner's unload keeps that library
    if !loader.can_unload() {
        keep_library(loader, loader_data);
        return;
    }
    loader.unload(loader_data).await.ok();
}

/// The library of a loaded plugin no record owns yet.
///
/// Dropped unclaimed, by a cancelled load, it stays mapped: work the plugin's factory started
/// may still run its code. The instance is declared after it, so it drops first.
struct PendingLibrary {
    loader: Arc<dyn PluginLoader>,
    data: Option<Box<dyn Any + Send + Sync>>,
    artifact_hash: Option<String>,
}

impl PendingLibrary {
    fn new(loader: &Arc<dyn PluginLoader>, data: Box<dyn Any + Send + Sync>) -> Self {
        let (data, artifact_hash) = match data.downcast::<HashedPluginData>() {
            Ok(hashed) => (hashed.data, Some(hashed.hash)),
            Err(data) => (data, None),
        };
        Self {
            loader: Arc::clone(loader),
            data: Some(data),
            artifact_hash,
        }
    }

    /// Hands the library to the plugin's record.
    fn claim(mut self) -> Option<Box<dyn Any + Send + Sync>> {
        self.data.take()
    }

    /// `discard_loaded` for the plugin of this library.
    async fn discard(mut self, instance: Arc<dyn Plugin>) {
        match self.data.take() {
            Some(data) => discard_loaded(instance, &self.loader, data).await,
            None => drop(instance),
        }
    }
}

impl Drop for PendingLibrary {
    fn drop(&mut self) {
        if let Some(data) = self.data.take() {
            keep_library(&self.loader, data);
        }
    }
}

/// A started load and its initialization task.
type LoadStart = (PluginId, tokio::task::JoinHandle<Result<(), String>>);

/// A plugin a scan loaded but has not started yet. The instance drops before its library.
type Prepared = (Arc<dyn Plugin>, PluginMetadata, PendingLibrary, PathBuf);

/// What the operator decided about the permissions a plugin newly asked for.
struct PermissionDecision {
    granted: Vec<String>,
    denied: Vec<String>,
    /// False when the operator refused to load the plugin at all.
    load: bool,
}

/// One load of a plugin: a later load of the same name is another one.
#[derive(Debug, Clone)]
pub struct PluginId {
    pub name: String,
    token: u64,
    /// Tokens count per manager
    manager: u64,
}

/// Core plugin management system
#[repr(C)]
pub struct PluginManager {
    plugins: SyncRwLock<Vec<LoadedPlugin>>,
    next_plugin_token: AtomicU64,
    loaders: RwLock<Vec<RegisteredLoader>>,
    pub handlers: Arc<ArcSwap<HandlerMap>>,
    pub java_versions: Arc<JavaVersions>,
    pub bedrock_versions: Arc<BedrockVersions>,
    unloaded_files: RwLock<HashSet<PathBuf>>,
    /// Plugin files that are known but not running, by path
    inactive: SyncRwLock<HashMap<PathBuf, PluginEntry>>,
    services: Arc<RwLock<Services>>,
    // Plugin state tracking
    plugin_states: RwLock<HashMap<String, PluginState>>,
    // Notification for plugin state changes
    state_notify: Arc<Notify>,
    // Background task for hot reloading
    hot_reload_task: RwLock<Option<JoinHandle<()>>>,
    hot_reload_enabled: AtomicBool,
    // Thread ID of the thread that created the plugin manager.
    // Permission prompts use rustyline, which is only safe on this thread.
    main_thread_id: ThreadId,
    /// Tells this manager's plugins from same-named ones of another manager
    id: u64,
    /// Held in shared mode by parallel world tick phases that verified no observing
    /// handlers exist, preventing mid-phase dynamic handler registration races.
    registration_barrier: SyncRwLock<()>,
}

/// Represents a successfully loaded plugin
///
/// OS specific issues
/// - Windows: Plugin cannot be unloaded, it can be only active or not
struct LoadedPlugin {
    token: u64,
    metadata: PluginMetadata,
    instance: Option<Arc<dyn Plugin>>,
    loader: Arc<dyn PluginLoader>,
    loader_data: Option<Box<dyn Any + Send + Sync>>,
    is_active: bool,
    /// Claimed by an unload that has not finished
    unloading: bool,
    context: Arc<Context>,
    path: PathBuf,
}

impl LoadedPlugin {
    /// Initialized and not torn down yet.
    const fn is_running(&self) -> bool {
        self.is_active && self.instance.is_some()
    }
}

/// Error types for plugin management
#[derive(Error, Debug)]
pub enum ManagerError {
    #[error("Plugin not found: {0}")]
    PluginNotFound(String),
    #[error("Loader error: {0}")]
    LoaderError(#[from] LoaderError),
    #[error("IO error: {0}")]
    IoError(#[from] std::io::Error),
    #[error("Dependency error: {0}")]
    DependencyError(String),
    #[error("Waiting on plugin {0} would deadlock, its initialization waits on the caller")]
    InitializationDeadlock(String),
}

impl ManagerError {
    /// Unload done, only the library stays loaded.
    #[must_use]
    pub const fn is_library_in_use(&self) -> bool {
        matches!(
            self,
            Self::LoaderError(LoaderError::LibraryInUse | LoaderError::CommandsResident)
        )
    }
}

impl Default for PluginManager {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl PluginManager {
    /// Create a new plugin manager with the given extra loaders and the native fallback loader
    #[must_use]
    pub fn new(extra_loaders: Vec<Arc<dyn PluginLoader>>) -> Self {
        // Place extra loaders (such as `WasmPluginLoader` and `NativeWitPluginLoader`) ahead of
        // the legacy Rust-ABI `NativePluginLoader`, which matches any OS shared library extension.
        let loaders = extra_loaders
            .into_iter()
            .chain(std::iter::once(
                Arc::new(NativePluginLoader) as Arc<dyn PluginLoader>
            ))
            .map(|loader| RegisteredLoader {
                owner: None,
                loader,
            })
            .collect();
        Self {
            plugins: SyncRwLock::new(Vec::new()),
            next_plugin_token: AtomicU64::new(0),
            loaders: RwLock::new(loaders),
            handlers: Arc::new(ArcSwap::from_pointee(HashMap::new())),
            java_versions: Arc::new(JavaVersions::new()),
            bedrock_versions: Arc::new(BedrockVersions::new()),
            unloaded_files: RwLock::new(HashSet::new()),
            inactive: SyncRwLock::new(HashMap::new()),
            services: Arc::new(RwLock::new(Services::default())),
            plugin_states: RwLock::new(HashMap::new()),
            state_notify: Arc::new(Notify::new()),
            hot_reload_task: RwLock::new(None),
            hot_reload_enabled: AtomicBool::new(false),
            main_thread_id: std::thread::current().id(),
            id: NEXT_MANAGER_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            registration_barrier: SyncRwLock::new(()),
        }
    }

    /// Holds a read barrier against concurrent dynamic event handler registration
    /// while a synchronous parallel world-tick phase runs without observing plugins.
    pub(crate) fn read_handler_registry(&self) -> std::sync::RwLockReadGuard<'_, ()> {
        self.registration_barrier
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Add a new plugin loader implementation
    pub async fn add_loader(
        self: &Arc<Self>,
        server: &Arc<Server>,
        loader: Arc<dyn PluginLoader>,
    ) -> LoaderRetry {
        self.add_owned_loader(server, None, loader).await
    }

    /// `owner`: plugin whose unload takes the loader off again. Refused once it unloads.
    pub(crate) async fn add_owned_loader(
        self: &Arc<Self>,
        server: &Arc<Server>,
        owner: Option<&Context>,
        loader: Arc<dyn PluginLoader>,
    ) -> LoaderRetry {
        // Checked under the sweep's lock: no add can land after it
        let mut loaders = self.loaders.write().await;
        if owner.is_some_and(Context::is_closed) {
            return LoaderRetry::Refused;
        }
        // One registration per loader: its owner is looked up by the loader alone
        if loaders
            .iter()
            .any(|registered| Arc::ptr_eq(&registered.loader, &loader))
        {
            warn!("Plugin loader is registered already, not adding it again");
            return LoaderRetry::Refused;
        }
        loaders.push(RegisteredLoader {
            owner: owner.map(|context| context.get_metadata().name.clone()),
            loader,
        });
        drop(loaders);

        // Try to load previously unloaded files with the new loader
        self.retry_unloaded_files(server).await
    }

    /// Retry loading files that couldn't be loaded previously
    async fn retry_unloaded_files(self: &Arc<Self>, server: &Arc<Server>) -> LoaderRetry {
        // From an on_load, e.g. a plugin adding its loader: a retried plugin may depend on or
        // wait on that caller. Off its task, so that wait is not taken for a cycle
        if self.initializing_caller().is_some() {
            let (manager, server) = (Arc::clone(self), Arc::clone(server));
            tokio::spawn(async move { manager.start_unloaded_files(&server).await });
            return LoaderRetry::Pending;
        }
        let loaded = join_all(self.start_unloaded_files(server).await)
            .await
            .into_iter()
            .filter(|result| matches!(result, Ok(Ok(()))))
            .count();
        LoaderRetry::Loaded(loaded)
    }

    /// Starts loading the files that couldn't be loaded previously.
    async fn start_unloaded_files(
        self: &Arc<Self>,
        server: &Arc<Server>,
    ) -> Vec<tokio::task::JoinHandle<Result<(), String>>> {
        let mut pending: Vec<PathBuf> =
            { self.unloaded_files.read().await.iter().cloned().collect() };
        let mut retry_tasks = Vec::new();
        // The files come in no set order, so one visited before its dependency is blocked on it.
        // Those go again for as long as a pass still starts something
        while !pending.is_empty() {
            let started = retry_tasks.len();
            let mut blocked = Vec::new();
            for path in pending {
                match self.start_loading_plugin(server, &path, None).await {
                    Ok((_, task)) => retry_tasks.push(task),
                    Err(ManagerError::DependencyError(_)) => blocked.push(path),
                    Err(_) => {}
                }
            }
            if retry_tasks.len() == started {
                break;
            }
            pending = blocked;
        }
        retry_tasks
    }

    /// Lets every loader run its per-tick work.
    pub fn tick_loaders(&self, server: &Arc<Server>) {
        if let Ok(loaders) = self.loaders.try_read() {
            for registered in loaders.iter() {
                registered.loader.on_tick(server);
            }
        }
    }

    /// Get a clone of the loaders for context use
    #[must_use]
    pub async fn get_loaders(&self) -> Vec<Arc<dyn PluginLoader>> {
        self.loaders
            .read()
            .await
            .iter()
            .map(|registered| Arc::clone(&registered.loader))
            .collect()
    }

    /// Loaders a load may use: not those of a plugin that is unloading.
    async fn usable_loaders(&self) -> Vec<Arc<dyn PluginLoader>> {
        let loaders = self.loaders.read().await;
        let plugins = self
            .plugins
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loaders
            .iter()
            .filter(|registered| {
                registered.owner.as_deref().is_none_or(|owner| {
                    plugins
                        .iter()
                        .any(|p| p.metadata.name == owner && !p.context.is_closed())
                })
            })
            .map(|registered| Arc::clone(&registered.loader))
            .collect()
    }

    /// Order plugins so that dependencies load before their dependents.
    ///
    /// Returns the load order together with the plugins that cannot be
    /// loaded, each with the reason. A plugin whose dependencies can never
    /// be satisfied (one is not installed, or they form a cycle) is left out
    /// on its own, so it cannot stop the healthy plugins from loading.
    fn topological_sort(plugins: &[(String, Vec<String>)]) -> (Vec<String>, Vec<(String, String)>) {
        fn visit(
            name: &str,
            deps_map: &HashMap<String, &Vec<String>>,
            plugin_names: &HashSet<String>,
            visited: &mut HashSet<String>,
            current_path: &mut HashSet<String>,
            sorted: &mut Vec<String>,
        ) -> Result<(), String> {
            if current_path.contains(name) {
                return Err(format!(
                    "Circular dependency detected involving plugin: {name}"
                ));
            }
            if !visited.contains(name) {
                current_path.insert(name.to_string());
                if let Some(deps) = deps_map.get(name) {
                    for dep in *deps {
                        if !plugin_names.contains(dep) {
                            return Err(format!("Plugin {name} depends on missing plugin: {dep}"));
                        }
                        visit(dep, deps_map, plugin_names, visited, current_path, sorted)?;
                    }
                }
                current_path.remove(name);
                visited.insert(name.to_string());
                sorted.push(name.to_string());
            }
            Ok(())
        }
        let mut sorted = Vec::new();
        let mut skipped = Vec::new();
        let mut visited = HashSet::new();
        let plugin_names: HashSet<String> = plugins.iter().map(|(n, _)| n.clone()).collect();
        let deps_map: HashMap<String, &Vec<String>> =
            plugins.iter().map(|(n, d)| (n.clone(), d)).collect();

        for (name, _) in plugins {
            // One path per root: a failed traversal must not leave entries
            // that would look like a cycle to the next root. Dependencies
            // the failed run already loaded stay loaded.
            let mut current_path = HashSet::new();
            if let Err(reason) = visit(
                name,
                &deps_map,
                &plugin_names,
                &mut visited,
                &mut current_path,
                &mut sorted,
            ) {
                skipped.push((name.clone(), reason));
            }
        }

        (sorted, skipped)
    }

    /// Ask the server owner which of the `pending` permissions a plugin may have
    ///
    /// This must only be called from the main thread, because the underlying
    /// `rustyline` console handle is neither `Send` nor `Sync`. Calling it from a
    /// different thread (e.g. the hot-reload watcher task) will panic.
    ///
    /// Returns `(decision, wait_time, cacheable)`. Denials without a prompt (non-main
    /// thread, no interactive console) are not cacheable so the user gets prompted
    /// again on the next load with a console.
    #[expect(clippy::print_stdout)]
    fn ask_permission_confirmation(
        &self,
        metadata: &PluginMetadata,
        pending: &[String],
    ) -> (PermissionDecision, std::time::Duration, bool) {
        use colored::Colorize;

        let denied_unasked = || PermissionDecision {
            granted: Vec::new(),
            denied: pending.to_vec(),
            load: false,
        };

        if std::thread::current().id() != self.main_thread_id {
            warn!(
                "Plugin \"{}\" ({}) requests permissions from a non-main thread. \
                 Permission prompts are only supported on the main thread. \
                 Denying permissions. To load this plugin interactively, restart the server.",
                metadata.name, metadata.version
            );
            return (denied_unasked(), Duration::ZERO, false);
        }

        let start_time = std::time::Instant::now();

        println!(
            "\n{} \"{}\" ({}) requests the following permissions:",
            "Plugin".bold(),
            metadata.name.cyan(),
            metadata.version.green()
        );
        for permission in pending {
            println!(
                "  - {}: {}",
                permission.yellow().bold(),
                permissions::get_permission_description(permission)
                    .unwrap_or("<unknown permission>")
                    .italic()
            );
        }

        let prompt = format!(
            "\n{} [a]llow all / [d]eny all and don't load / [R]eview each: ",
            "Which of these permissions should the plugin get?".bold()
        );

        let rl_taken = if let Some(logger_option) = crate::LOGGER_IMPL.get()
            && let Some((wrapper, _, _)) = logger_option
            && let Some(rl) = wrapper.take_readline()
        {
            Some((wrapper, rl))
        } else {
            None
        };

        let Some((wrapper, mut rl)) = rl_taken else {
            warn!(
                "No interactive console to confirm permissions for plugin \"{}\"; pre-approve them with `allowed_permissions` in `[plugins.overrides.\"{}\"]`",
                metadata.name, metadata.name
            );
            return (denied_unasked(), start_time.elapsed(), false);
        };

        // Only an answer is a decision; EOF or an interrupt leaves nothing to remember
        let mut decision = PermissionDecision {
            granted: Vec::new(),
            denied: Vec::new(),
            load: true,
        };
        let mut cacheable = true;
        if let Ok(line) = rl.readline(&prompt) {
            match line.trim().to_lowercase().as_str() {
                "a" | "allow" | "all" => decision.granted = pending.to_vec(),
                "d" | "deny" => {
                    decision.denied = pending.to_vec();
                    decision.load = false;
                }
                _ => {
                    for (index, permission) in pending.iter().enumerate() {
                        let question = format!("Allow {}? [y/N]: ", permission.yellow().bold());
                        match rl.readline(&question) {
                            Ok(answer)
                                if matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") =>
                            {
                                decision.granted.push(permission.clone());
                            }
                            Ok(_) => decision.denied.push(permission.clone()),
                            Err(_) => {
                                // Keep what was answered, ask about the rest next time
                                cacheable = index > 0;
                                decision.load = cacheable;
                                break;
                            }
                        }
                    }
                }
            }
        } else {
            decision = denied_unasked();
            cacheable = false;
        }
        wrapper.return_readline(rl);

        (decision, start_time.elapsed(), cacheable)
    }

    /// Spawn initialization for a single plugin
    #[allow(clippy::too_many_lines)]
    async fn spawn_plugin_initialization(
        self: &Arc<Self>,
        server: Arc<Server>,
        // Before `instance`: a cancelled call drops parameters last to first, the instance's
        // code must still be mapped when it drops
        library: PendingLibrary,
        instance: Arc<dyn Plugin>,
        metadata: PluginMetadata,
        path: PathBuf,
        // As in `start_loading_plugin`, for a load that has to start over
        expected: Option<&str>,
    ) -> Result<LoadStart, ManagerError> {
        let loader = Arc::clone(&library.loader);
        let context = Arc::new(Context::new(
            metadata.clone(),
            server.clone(),
            Arc::clone(self),
            Arc::clone(&LOGGER_IMPL),
        ));

        let plugin_path = path.clone();

        // Unload drops every node under `{name}:`: no server namespace, no other plugin's
        let invalid = if RESERVED_NAMESPACES.contains(&metadata.name.as_str()) {
            Some("is reserved by the server")
        } else if metadata.name.contains(':') {
            Some("contains ':'")
        } else {
            None
        };
        if let Some(invalid) = invalid {
            let reason = format!("name {} {invalid}", metadata.name);
            self.mark_inactive(&path, Some(&metadata), PluginStatus::Failed(reason.clone()));
            library.discard(instance).await;
            return Err(ManagerError::LoaderError(LoaderError::RuntimeError(
                format!("Plugin \"{}\": {reason}", metadata.name),
            )));
        }

        // Claiming the name and inserting the record: two loads of
        // the same plugin would otherwise both initialize and register handlers
        let token = self
            .next_plugin_token
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // `None`: taken off already, or its owner is closed. The owner goes by token, a
        // same-named replacement must not vouch for a retired loader. Looked up under the
        // loaders lock: the owner's record keeps its name until its loader is off
        let owner = {
            let loaders = self.loaders.read().await;
            match loaders
                .iter()
                .find(|registered| Arc::ptr_eq(&registered.loader, &loader))
                .map(|registered| registered.owner.as_deref())
            {
                None => None,
                Some(None) => Some(None),
                Some(Some(owner)) => self
                    .plugins
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .find(|p| p.metadata.name == owner && !p.context.is_closed())
                    .map(|p| Some(p.token)),
            }
        };
        // States first, then plugins, like `plugin_entries`; the Loading state is set in the same
        // section so an unload in between cannot leave it stuck
        let mut states = self.plugin_states.write().await;
        let drain_regions;
        let reserved = {
            let mut plugins = self
                .plugins
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            drain_regions = server.advanced_config.world.region_tick_scheduler
                && owner == Some(None)
                && !plugins.iter().any(|plugin| plugin.is_active);
            // Same lock as the owner's children snapshot, which comes after it closes: a child
            // either shows up in it or sees the owner closed
            let owner_gone = match owner {
                None => true,
                Some(None) => false,
                Some(Some(owner)) => !plugins
                    .iter()
                    .any(|p| p.token == owner && !p.context.is_closed()),
            };
            // TODO: recheck the dependencies here, one can be unloaded since they were checked
            if owner_gone {
                Err((library, true))
            } else if plugins.iter().any(|p| p.metadata.name == metadata.name) {
                Err((library, false))
            } else {
                plugins.push(LoadedPlugin {
                    token,
                    metadata: metadata.clone(),
                    instance: None, // Will be set after successful initialization
                    loader: loader.clone(),
                    loader_data: library.claim(),
                    is_active: false, // Will be set to true after successful initialization
                    unloading: false,
                    context: context.clone(),
                    path,
                });
                states.insert(metadata.name.clone(), PluginState::Loading);
                Ok(())
            }
        };
        drop(states);

        if let Err((library, owner_gone)) = reserved {
            // Nothing owns the runtime the loader built -> release it again
            library.discard(instance).await;
            let reason = if owner_gone {
                // Tried again once a loader for it is added. One added before the insert
                // may have retried already, so it loads again here then, for this caller
                self.unloaded_files
                    .write()
                    .await
                    .insert(plugin_path.clone());
                let usable = self.usable_loaders().await;
                if usable.iter().any(|loader| loader.can_load(&plugin_path)) {
                    return self
                        .start_loading_boxed(&server, &plugin_path, expected)
                        .await;
                }
                "lost its loader to an unload"
            } else {
                "is already loaded"
            };
            return Err(ManagerError::LoaderError(LoaderError::RuntimeError(
                format!("Plugin \"{}\" {reason}", metadata.name),
            )));
        }

        // Spawn async task for plugin initialization
        let self_ref_clone = Arc::clone(self);
        let state_notify = Arc::clone(&self.state_notify);
        let plugin_name = metadata.name.clone();
        let manager_id = self.id;
        let id = PluginId {
            name: plugin_name.clone(),
            token,
            manager: manager_id,
        };
        let loader_clone = loader.clone();

        let task = server.spawn_task(async move {
            // A panic must still reach the failure path, or the plugin stays Loading forever
            let mut load_started = false;
            let result = INITIALIZING_PLUGIN
                .scope(
                    (manager_id, plugin_name.clone()),
                    // Called inside the block: a panic before the future exists is caught too
                    AssertUnwindSafe(async {
                        // Reservation blocks new independent turns. Finish any already in flight
                        // before the first plugin can access the world during a live load.
                        if drain_regions {
                            let worlds = context.server.worlds.load_full();
                            let pending = worlds.iter().map(|world| world.finish_regional_ticks());
                            for result in futures::future::join_all(pending).await {
                                result.map_err(|err| err.to_string())?;
                            }
                        }
                        load_started = true;
                        instance.on_load(context.clone()).await
                    })
                        .catch_unwind(),
                )
                .await
                .unwrap_or_else(|_| Err("on_load panicked".to_string()));
            match result {
                Ok(()) => {
                    // Update plugin state to loaded
                    let still_reserved = {
                        let mut plugins = self_ref_clone
                            .plugins
                            .write()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if let Some(plugin) = plugins.iter_mut().find(|p| p.token == token) {
                            plugin.instance = Some(instance);
                            plugin.is_active = true;
                            true
                        } else {
                            false
                        }
                    };

                    // Unloaded while it was still initializing, so this load owns nothing
                    // any more
                    if !still_reserved {
                        warn!(
                            "Plugin {plugin_name} was unloaded while it was initializing, dropping the load"
                        );
                        state_notify.notify_waiters();
                        return Err("Unloaded while it was initializing".to_string());
                    }

                    self_ref_clone
                        .plugin_states
                        .write()
                        .await
                        .insert(plugin_name.clone(), PluginState::Loaded);
                    self_ref_clone
                        .inactive
                        .write()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(&plugin_path);
                    state_notify.notify_waiters();

                    info!("Loaded {} ({})", metadata.name, metadata.version);

                    if !metadata.permissions.is_empty() {
                        warn!(
                            "Plugin \"{}\" uses the following permissions: {:?}",
                            metadata.name, metadata.permissions
                        );
                    }
                    Ok(())
                }
                Err(e) => {
                    // Handle initialization failure
                    let error_msg = format!("Initialization failed: {e}");

                    // Failed before the cleanup: a child's on_load waiting on this plugin must
                    // go on, unloading that child below waits for it. The record keeps the name.
                    // Marked unloading, so an owner's unload still waits for this cleanup
                    let held = {
                        let mut states = self_ref_clone.plugin_states.write().await;
                        let held = self_ref_clone
                            .plugins
                            .write()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .iter_mut()
                            .find(|p| p.token == token)
                            .map(|p| p.unloading = true)
                            .is_some();
                        if held {
                            states.insert(
                                plugin_name.clone(),
                                PluginState::Failed(error_msg.clone()),
                            );
                        }
                        held
                    };
                    state_notify.notify_waiters();
                    if !held {
                        error!("Failed to initialize plugin {plugin_name}: {error_msg}");
                        return Err(e);
                    }
                    let _unloading = UnloadGuard {
                        manager: &self_ref_clone,
                        token,
                    };

                    // on_load may have registered handlers, commands or permissions before
                    // failing partway through, leaving them would block every future load.
                    // Closed first: it can't add a loader the children snapshot misses
                    context.close();
                    let children_unloading =
                        !self_ref_clone.unload_children(&plugin_name).await;
                    let owner = self_ref_clone.loader_owner(&loader_clone).await;
                    let mut registrations = self_ref_clone.take_registrations(&plugin_name).await;
                    context.unregister_commands();
                    context.unregister_permissions();
                    context.unregister_worldgen_overlays();
                    if load_started {
                        // Unloading too: an owner unload its on_unload waits on gives up right away
                        let mut unloading =
                            UNLOADING_PLUGINS.try_with(Clone::clone).unwrap_or_default();
                        unloading.push((manager_id, token));
                        let _ = UNLOADING_PLUGINS
                            .scope(
                                unloading,
                                AssertUnwindSafe(async { instance.on_unload(context.clone()).await })
                                    .catch_unwind(),
                            )
                            .await;
                        // on_unload can register again, that must not outlive the library
                        registrations.extend(self_ref_clone.take_registrations(&plugin_name).await);
                    }
                    // Last sweep: the plugin's own tasks can't register past it
                    context.seal();
                    context.unregister_commands();
                    context.unregister_permissions();
                    context.unregister_worldgen_overlays();
                    self_ref_clone.pin_owner(&context, owner.as_deref());
                    // The instance's code lives in the library, so drop it before unloading
                    drop(instance);

                    // Get the loader data before removing the plugin
                    let loader_data: Option<Box<dyn Any + Send + Sync>> = {
                        let mut plugins = self_ref_clone
                            .plugins
                            .write()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        plugins
                            .iter_mut()
                            .find(|p| p.token == token)
                            .and_then(|plugin| plugin.loader_data.take())
                    };

                    // Library still in use: stays leaked, the name is free again anyway
                    if let Some(data) = loader_data {
                        release_library(
                            &plugin_name,
                            registrations,
                            None,
                            &loader_clone,
                            data,
                            context.has_commands(),
                            children_unloading,
                        )
                        .await
                        .ok();
                    }

                    // Same states-then-plugins section as the reservation, so a new load of
                    // this name cannot reserve in between and get its state overwritten
                    let owned = {
                        let mut states = self_ref_clone.plugin_states.write().await;
                        let owned = {
                            let mut plugins = self_ref_clone
                                .plugins
                                .write()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            let index = plugins.iter().position(|p| p.token == token);
                            if let Some(index) = index {
                                plugins.remove(index);
                            }
                            index.is_some()
                        };
                        if owned {
                            states.insert(
                                plugin_name.clone(),
                                PluginState::Failed(error_msg.clone()),
                            );
                            // Keep it listed with its error, so it can be tried again. In this
                            // section: a load reserving the name next clears the entry after it
                            self_ref_clone.mark_inactive(
                                &plugin_path,
                                Some(&metadata),
                                PluginStatus::Failed(error_msg.clone()),
                            );
                        }
                        owned
                    };
                    state_notify.notify_waiters();

                    // Unloaded during on_unload
                    if !owned {
                        error!("Failed to initialize plugin {plugin_name}: {error_msg}");
                        return Err(e);
                    }

                    error!("Failed to initialize plugin {plugin_name}: {error_msg}");
                    Err(e)
                }
            }
        });

        Ok((id, task))
    }

    /// Load all plugins from the plugin directory
    #[allow(clippy::too_many_lines)]
    pub async fn load_plugins(
        self: &Arc<Self>,
        server: &Arc<Server>,
    ) -> Result<std::time::Duration, ManagerError> {
        let path = Path::new(PLUGIN_DIR);

        if !path.exists() {
            std::fs::create_dir(path)?;
            return Ok(std::time::Duration::ZERO);
        }

        let mut prepared_plugins = Vec::new();
        let loaders = self.usable_loaders().await;

        for entry in std::fs::read_dir(path)? {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    self.discard_prepared(prepared_plugins, &e.to_string())
                        .await;
                    return Err(e.into());
                }
            };
            let path = entry.path();

            if path.is_dir() {
                continue;
            }

            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("deactivated"))
            {
                continue;
            }

            // Loading a resident file again would build a second instance and loader handle
            if self.is_path_resident(&path) {
                continue;
            }

            // Find a loader that can handle this file
            let mut loader_found = false;
            for loader in &loaders {
                if loader.can_load(&path) {
                    if Self::is_rejected_before_load(server, loader, &path) {
                        error!(
                            "Plugin file {:?} is unsigned or invalid and allow_unsigned is disabled in configuration, skipping.",
                            path
                        );
                        self.mark_inactive(&path, None, PluginStatus::Unsigned);
                        loader_found = true;
                        break;
                    }
                    match loader.load(&path).await {
                        Ok((instance, metadata, loader_data)) => {
                            let library = PendingLibrary::new(loader, loader_data);
                            let instance = instance;
                            // A rescan must not register a second copy of something still resident
                            if self.is_plugin_loaded(&metadata.name) {
                                library.discard(instance).await;
                                loader_found = true;
                                break;
                            }

                            let plugin_override =
                                server.advanced_config.plugins.overrides.get(&metadata.name);

                            if plugin_override.is_some_and(|o| !o.enabled) {
                                info!(
                                    "Plugin \"{}\" is disabled in configuration, skipping.",
                                    metadata.name
                                );
                                self.mark_inactive(&path, Some(&metadata), PluginStatus::Disabled);
                                library.discard(instance).await;
                                loader_found = true;
                                break;
                            }

                            let allow_unsigned = plugin_override
                                .and_then(|o| o.allow_unsigned)
                                .unwrap_or(server.advanced_config.plugins.allow_unsigned);

                            if !allow_unsigned && !loader.is_signed(&path) {
                                error!(
                                    "Plugin \"{}\" ({:?}) is unsigned or invalid and allow_unsigned is disabled in configuration, skipping.",
                                    metadata.name, path
                                );
                                self.mark_inactive(&path, Some(&metadata), PluginStatus::Unsigned);
                                library.discard(instance).await;
                                loader_found = true;
                                break;
                            }

                            prepared_plugins.push((instance, metadata, library, path.clone()));
                            loader_found = true;
                        }
                        Err(err) => {
                            error!("Failed to load plugin from {:?}: {}", path, err);
                            self.mark_load_failed(&path, &err);
                            loader_found = true;
                        }
                    }
                    break;
                }
            }

            if !loader_found {
                self.unloaded_files.write().await.insert(path.clone());
            }
        }

        // Files declaring a name another file of this scan declared: released through their
        // loader, the first one scanned loads
        let (prepared_plugins, duplicates): (Vec<Prepared>, Vec<Prepared>) = {
            let mut names = HashSet::new();
            prepared_plugins
                .into_iter()
                .partition(|(_, metadata, _, _)| names.insert(metadata.name.clone()))
        };
        if !duplicates.is_empty() {
            for (_, metadata, _, path) in &duplicates {
                warn!(
                    "Skipping plugin {path:?}: another file declares the name \"{}\"",
                    metadata.name
                );
            }
            self.discard_prepared(duplicates, "another file declares the same name")
                .await;
        }

        // Resolve dependencies
        let mut metadata_list: Vec<(String, Vec<String>)> = prepared_plugins
            .iter()
            .map(|(_, m, _, _)| (m.name.clone(), m.dependencies.clone()))
            .collect();
        // A needed dependency that is still loading must finish (or fail) before it counts. The
        // plugin calling this from its own on_load is never waited for, it would wait on itself
        let caller = self.initializing_caller();
        let needed: HashSet<&String> = metadata_list.iter().flat_map(|(_, deps)| deps).collect();
        let loading: Vec<String> = self
            .plugin_states
            .read()
            .await
            .iter()
            .filter(|(name, state)| {
                matches!(state, PluginState::Loading)
                    && needed.contains(name)
                    && caller.as_ref() != Some(*name)
            })
            .map(|(name, _)| name.clone())
            .collect();
        // One that can't be waited on counts as missing, failing only its dependents below
        for name in loading {
            if let Err(e) = self.wait_for_initialization(&name).await {
                warn!("Not waiting on plugin {name}: {e}");
            }
        }
        // Active plugins satisfy dependencies, they are already initialized, so they have none left
        // to resolve. Records still loading or kept after an unload are not active
        let resident: Vec<(String, Vec<String>)> = self
            .plugins
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|p| p.is_active)
            .map(|p| (p.metadata.name.clone(), Vec::new()))
            .collect();
        metadata_list.extend(resident);
        // A dependency that is neither prepared nor active fails only its dependents, in the
        // activity check below, not the whole pass
        let known: HashSet<String> = metadata_list.iter().map(|(name, _)| name.clone()).collect();
        for (_, deps) in &mut metadata_list {
            deps.retain(|dep| known.contains(dep));
        }

        let (sorted_names, skipped) = Self::topological_sort(&metadata_list);

        // Map names back to prepared plugins
        let mut plugins_map: HashMap<String, Prepared> = prepared_plugins
            .into_iter()
            .map(|(i, m, l, p)| (m.name.clone(), (i, m, l, p)))
            .collect();
        // Missing dependencies were dropped above, a cycle is what is left to skip one here
        for (name, reason) in skipped {
            error!("Skipping plugin {name}: {reason}");
            if let Some(prepared) = plugins_map.remove(&name) {
                self.discard_prepared(vec![prepared], &reason).await;
            }
        }

        let mut total_wait_time = std::time::Duration::ZERO;

        for name in sorted_names {
            if let Some((instance, mut metadata, library, path)) = plugins_map.remove(&name) {
                // Declared after `library`, so a cancelled load drops it before its library
                let instance = instance;
                // A dependency that failed or was skipped earlier in this pass is not active
                let missing = metadata
                    .dependencies
                    .iter()
                    .find(|dep| !self.is_plugin_active(dep));
                if let Some(dep) = missing {
                    // TODO: retry it once a dependency this pass could not wait on finishes
                    // initializing
                    let reason = format!("dependency {dep} is not active");
                    warn!("Skipping plugin \"{}\": {reason}", metadata.name);
                    self.mark_inactive(&path, Some(&metadata), PluginStatus::Failed(reason));
                    library.discard(instance).await;
                    continue;
                }

                let (granted, wait_time) = self
                    .clone()
                    .check_permissions_cached(
                        &library,
                        &metadata,
                        Path::new(PLUGIN_DIR),
                        &server.advanced_config.plugins,
                    )
                    .await;

                total_wait_time += wait_time;

                let Some(granted) = granted else {
                    warn!(
                        "Permission denied for plugin \"{}\", skipping loading.",
                        metadata.name
                    );
                    self.mark_inactive(&path, Some(&metadata), PluginStatus::PermissionDenied);
                    library.discard(instance).await;
                    continue;
                };
                metadata.permissions = granted;

                match self
                    .spawn_plugin_initialization(
                        server.clone(),
                        library,
                        instance,
                        metadata,
                        path,
                        None,
                    )
                    .await
                {
                    // Its on_load waiting on this caller is refused instead of deadlocking. It
                    // keeps initializing, the rest of the pass goes on without it
                    Ok((id, task)) => match self.enter_init_wait(&id.name) {
                        Ok(_wait) => {
                            // We must await each initialization to ensure dependencies are ready
                            if let Err(err) = task.await {
                                error!("Plugin initialization task panicked: {}", err);
                            }
                        }
                        Err(e) => error!("Not waiting on plugin {name}: {e}"),
                    },
                    Err(err) => error!("{}", err),
                }
            }
        }

        Ok(total_wait_time)
    }

    /// Releases plugins a scan loaded but will not start, listing them with `reason`.
    async fn discard_prepared(&self, prepared: Vec<Prepared>, reason: &str) {
        for (instance, metadata, library, path) in prepared {
            self.mark_inactive(
                &path,
                Some(&metadata),
                PluginStatus::Failed(reason.to_string()),
            );
            library.discard(instance).await;
        }
    }

    /// Works out which of the plugin's requested permissions it gets, asking the operator about
    /// each one that was never decided for this exact binary. Returns `None` for the permissions
    /// when the plugin must not load.
    #[allow(clippy::too_many_lines)]
    async fn check_permissions_cached(
        &self,
        library: &PendingLibrary,
        metadata: &PluginMetadata,
        plugin_dir: &Path,
        plugin_config: &PluginsConfig,
    ) -> (Option<Vec<String>>, std::time::Duration) {
        let plugin_override = plugin_config.overrides.get(&metadata.name);

        let is_blocked = |p: &str| {
            plugin_config.blocked_permissions.iter().any(|b| b == p)
                || plugin_override.is_some_and(|o| o.blocked_permissions.iter().any(|b| b == p))
        };

        let is_pre_allowed = |p: &str| {
            plugin_config.allowed_permissions.iter().any(|a| a == p)
                || plugin_override.is_some_and(|o| o.allowed_permissions.iter().any(|a| a == p))
        };

        let mut requested: Vec<String> = Vec::new();
        for permission in &metadata.permissions {
            if !is_blocked(permission) && !requested.contains(permission) {
                requested.push(permission.clone());
            }
        }

        // A restriction, not a capability: dropping it would widen the plugin's network access
        let is_restriction = |p: &str| p == permissions::NETWORK_LOOPBACK;

        // Same rule as the runtime: the config or the permission limits sockets to loopback
        let loopback_restricted = plugin_override
            .and_then(|o| o.loopback_only)
            .unwrap_or(plugin_config.loopback_only)
            || requested.iter().any(|p| is_restriction(p));

        let cache_path = library.artifact_hash.as_deref().map(|hash| {
            cache::PermissionCacheEntry::path(&plugin_dir.join(PERMISSION_CACHE_DIR), hash)
        });
        let mut entry = if let Some(cache_path) = &cache_path {
            match cache::PermissionCacheEntry::load(cache_path).await {
                Ok(entry) => entry,
                Err(error) => {
                    warn!(
                        "Could not read permission cache for plugin \"{}\": {error}",
                        metadata.name
                    );
                    None
                }
            }
        } else {
            None
        };
        // Network grants given under the restriction don't carry over once it is gone
        if let Some(entry) = entry.as_mut()
            && entry.loopback_restricted
            && !loopback_restricted
        {
            entry.granted.retain(|p| !p.starts_with("network."));
        }
        let is_known = |p: &str| entry.as_ref().is_some_and(|e| e.decided(p));
        let is_granted = |p: &str| {
            is_restriction(p)
                || is_pre_allowed(p)
                || entry.as_ref().is_some_and(|e| e.is_granted(p))
        };

        // Config pre-approval wins over any earlier refusal
        if requested
            .iter()
            .all(|p| is_restriction(p) || is_pre_allowed(p))
        {
            return (Some(requested), std::time::Duration::ZERO);
        }

        // A permission the operator was never asked about, new plugins and updates alike
        let pending: Vec<String> = requested
            .iter()
            .filter(|p| !is_granted(p) && !is_known(p))
            .cloned()
            .collect();

        let granted_from = |extra: &[String]| -> Vec<String> {
            requested
                .iter()
                .filter(|p| is_granted(p) || extra.contains(p))
                .cloned()
                .collect()
        };

        if pending.is_empty() {
            // Nothing to ask: only a plugin the operator turned away stays out
            let load = entry.as_ref().is_none_or(|e| e.load);
            return (load.then(|| granted_from(&[])), std::time::Duration::ZERO);
        }

        let (decision, wait_time, cacheable) = if plugin_config.ask_permission_confirmation {
            self.ask_permission_confirmation(metadata, &pending)
        } else {
            info!(
                "Auto-approving permissions for plugin \"{}\" (ask_permission_confirmation is disabled)",
                metadata.name
            );
            (
                PermissionDecision {
                    granted: pending.clone(),
                    denied: Vec::new(),
                    load: true,
                },
                std::time::Duration::ZERO,
                true,
            )
        };

        if cacheable && let Some(cache_path) = cache_path {
            let mut updated = entry.clone().unwrap_or_default();
            updated.granted.extend(decision.granted.iter().cloned());
            updated.denied.extend(decision.denied.iter().cloned());
            updated.load = decision.load;
            updated.loopback_restricted = loopback_restricted;
            if let Err(error) = updated.save(&cache_path).await {
                warn!(
                    "Could not save permission cache for plugin \"{}\": {error}",
                    metadata.name
                );
            }
        }

        let granted = granted_from(&decision.granted);
        (decision.load.then_some(granted), wait_time)
    }

    // Boxed: a load turned away from a retired loader loads again through it
    fn start_loading_boxed<'a>(
        self: &'a Arc<Self>,
        server: &'a Arc<Server>,
        path: &'a Path,
        expected: Option<&'a str>,
    ) -> BoxFuture<'a, Result<LoadStart, ManagerError>> {
        Box::pin(self.start_loading_plugin(server, path, expected))
    }

    /// Start loading a plugin asynchronously
    ///
    /// With `expected`, a file declaring another name is refused before its `on_load` runs.
    #[allow(clippy::too_many_lines)]
    async fn start_loading_plugin(
        self: &Arc<Self>,
        server: &Arc<Server>,
        path: &Path,
        expected: Option<&str>,
    ) -> Result<LoadStart, ManagerError> {
        if !server.advanced_config.plugins.enabled {
            return Err(ManagerError::LoaderError(LoaderError::RuntimeError(
                "Plugin system is disabled in configuration".to_string(),
            )));
        }

        let loaders = self.usable_loaders().await;
        for loader in &loaders {
            if loader.can_load(path) {
                // A loader took it, so it is no longer waiting for one
                self.unloaded_files.write().await.remove(path);

                if Self::is_rejected_before_load(server, loader, path) {
                    self.mark_inactive(path, None, PluginStatus::Unsigned);
                    return Err(ManagerError::LoaderError(LoaderError::RuntimeError(
                        format!(
                            "Plugin file {} is unsigned or invalid and allow_unsigned is disabled",
                            path.display()
                        ),
                    )));
                }

                // TODO: refuse a path that still has a record, like the directory scan does
                let (instance, mut metadata, loader_data) = match loader.load(path).await {
                    Ok(loaded) => loaded,
                    Err(err) => {
                        error!("Failed to load plugin from {:?}: {}", path, err);
                        self.mark_load_failed(path, &err);
                        return Err(err.into());
                    }
                };
                // A cancelled load keeps the library, the waits below can take long
                let library = PendingLibrary::new(loader, loader_data);
                // Declared after `library`, so a cancelled load drops it before its library
                let instance = instance;

                if expected.is_some_and(|expected| expected != metadata.name) {
                    // Listed under the name it declares now, so it can be loaded by that
                    self.mark_inactive(path, Some(&metadata), PluginStatus::Unloaded);
                    library.discard(instance).await;
                    return Err(ManagerError::LoaderError(LoaderError::RuntimeError(
                        format!("{} now declares {}", path.display(), metadata.name),
                    )));
                }

                let plugin_override = server.advanced_config.plugins.overrides.get(&metadata.name);

                if plugin_override.is_some_and(|o| !o.enabled) {
                    self.mark_inactive(path, Some(&metadata), PluginStatus::Disabled);
                    library.discard(instance).await;
                    return Err(ManagerError::LoaderError(LoaderError::RuntimeError(
                        format!("Plugin \"{}\" is disabled in configuration", metadata.name),
                    )));
                }

                let allow_unsigned = plugin_override
                    .and_then(|o| o.allow_unsigned)
                    .unwrap_or(server.advanced_config.plugins.allow_unsigned);

                if !allow_unsigned && !loader.is_signed(path) {
                    self.mark_inactive(path, Some(&metadata), PluginStatus::Unsigned);
                    library.discard(instance).await;
                    return Err(ManagerError::LoaderError(LoaderError::RuntimeError(
                        format!(
                            "Plugin \"{}\" is unsigned or invalid and allow_unsigned is disabled",
                            metadata.name
                        ),
                    )));
                }

                // A dependency still initializing must finish first, one that can't be waited on
                // counts as missing
                let mut missing = None;
                for dep in &metadata.dependencies {
                    if self.wait_for_initialization(dep).await.is_err()
                        || !self.is_plugin_active(dep)
                    {
                        missing = Some(dep.clone());
                        break;
                    }
                }
                if let Some(dep) = missing {
                    let reason = format!("dependency {dep} is not active");
                    self.mark_inactive(path, Some(&metadata), PluginStatus::Failed(reason.clone()));
                    library.discard(instance).await;
                    // Tried again when a loader is added: the dependency may come with it
                    self.unloaded_files.write().await.insert(path.to_path_buf());
                    return Err(ManagerError::DependencyError(format!(
                        "Plugin \"{}\": {reason}",
                        metadata.name
                    )));
                }

                let (granted, _) = self
                    .check_permissions_cached(
                        &library,
                        &metadata,
                        Path::new(PLUGIN_DIR),
                        &server.advanced_config.plugins,
                    )
                    .await;

                let Some(granted) = granted else {
                    warn!(
                        "Permission denied for plugin \"{}\", skipping loading.",
                        metadata.name
                    );
                    self.mark_inactive(path, Some(&metadata), PluginStatus::PermissionDenied);
                    library.discard(instance).await;
                    return Err(ManagerError::LoaderError(LoaderError::RuntimeError(
                        "Permission denied".to_string(),
                    )));
                };
                metadata.permissions = granted;

                return self
                    .spawn_plugin_initialization(
                        server.clone(),
                        library,
                        instance,
                        metadata,
                        path.to_path_buf(),
                        expected,
                    )
                    .await;
            }
        }

        // No loader could handle this file, track it for future attempts
        self.unloaded_files.write().await.insert(path.to_path_buf());

        Err(ManagerError::PluginNotFound(
            path.to_string_lossy().to_string(),
        ))
    }

    /// Attempt to load a single plugin file, returns the plugin the file declares
    pub async fn try_load_plugin(
        self: &Arc<Self>,
        server: &Arc<Server>,
        path: &Path,
    ) -> Result<PluginId, ManagerError> {
        self.try_load_expecting(server, path, None).await
    }

    /// `try_load_plugin` for a known plugin: fails without running any of the plugin's hooks when
    /// the file declares another name than `name` by now.
    pub(crate) async fn try_load_named(
        self: &Arc<Self>,
        server: &Arc<Server>,
        path: &Path,
        name: &str,
    ) -> Result<PluginId, ManagerError> {
        self.try_load_expecting(server, path, Some(name)).await
    }

    async fn try_load_expecting(
        self: &Arc<Self>,
        server: &Arc<Server>,
        path: &Path,
        expected: Option<&str>,
    ) -> Result<PluginId, ManagerError> {
        let (id, task) = self.start_loading_plugin(server, path, expected).await?;
        // Its on_load waiting on this caller is refused instead of deadlocking
        let _wait = self.enter_init_wait(&id.name)?;
        task.await
            .map_err(|e| {
                ManagerError::LoaderError(LoaderError::InitializationFailed(format!(
                    "Task join error: {e}"
                )))
            })?
            .map_err(|e| ManagerError::LoaderError(LoaderError::InitializationFailed(e)))?;
        Ok(id)
    }

    /// Wait until a plugin is no longer initializing, whether it succeeded or failed.
    ///
    /// From an `on_load`, waiting on a plugin whose initialization waits on the caller (or on the
    /// caller itself) fails instead of deadlocking.
    pub async fn wait_for_initialization(&self, plugin_name: &str) -> Result<(), ManagerError> {
        let _wait = self.enter_init_wait(plugin_name)?;
        loop {
            // Create the waiter before checking, so a notify in between is not missed
            let notified = self.state_notify.notified();
            if !matches!(
                self.plugin_states.read().await.get(plugin_name),
                Some(PluginState::Loading)
            ) {
                return Ok(());
            }
            notified.await;
        }
    }

    /// `wait_for_initialization`, for the load `token` of `name` only.
    async fn wait_for_load(&self, name: &str, token: u64) -> Result<(), ManagerError> {
        // Gone already: a later load of the name is not this one, waiting on it is no cycle
        if !self.holds_load(token) {
            return Err(ManagerError::PluginNotFound(name.to_string()));
        }
        let _wait = self.enter_init_wait(name)?;
        loop {
            let notified = self.state_notify.notified();
            // One record per name, so a Loading state with this record is this load's
            let loading = matches!(
                self.plugin_states.read().await.get(name),
                Some(PluginState::Loading)
            ) && self.holds_load(token);
            if !loading {
                return Ok(());
            }
            notified.await;
        }
    }

    /// Whether the record of load `token` is still there.
    fn holds_load(&self, token: u64) -> bool {
        self.plugins
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .any(|p| p.token == token)
    }

    /// The plugin of this manager whose `on_load` runs on this task, if any.
    fn initializing_caller(&self) -> Option<String> {
        INITIALIZING_PLUGIN
            .try_with(|(manager, name)| (*manager == self.id).then(|| name.clone()))
            .ok()
            .flatten()
    }

    /// Records that the calling `on_load` waits on `plugin_name`, unless that closes a cycle.
    ///
    /// `None` outside an `on_load`, nothing waits on such a caller.
    // TODO: key edges by load token, a finished load of the name can still read as a cycle
    fn enter_init_wait(&self, plugin_name: &str) -> Result<Option<InitWait>, ManagerError> {
        let Ok(caller) = INITIALIZING_PLUGIN.try_with(Clone::clone) else {
            return Ok(None);
        };
        let awaited = (self.id, plugin_name.to_string());
        let mut waits = INIT_WAITS.lock().unwrap_or_else(PoisonError::into_inner);
        // Follow what `plugin_name` waits on, reaching the caller means it waits on the caller
        let mut pending = vec![awaited.clone()];
        let mut seen = HashSet::new();
        while let Some(name) = pending.pop() {
            if name == caller {
                return Err(ManagerError::InitializationDeadlock(
                    plugin_name.to_string(),
                ));
            }
            pending.extend(
                waits
                    .iter()
                    .filter(|(waiter, _)| *waiter == name)
                    .map(|(_, next)| next.clone()),
            );
            seen.insert(name);
            pending.retain(|name| !seen.contains(name));
        }
        let edge = (caller, awaited);
        waits.push(edge.clone());
        Ok(Some(InitWait { edge }))
    }

    /// Wait for a plugin to finish loading
    pub async fn wait_for_plugin(&self, plugin_name: &str) -> Result<(), ManagerError> {
        loop {
            self.wait_for_initialization(plugin_name).await?;
            match self.plugin_states.read().await.get(plugin_name).cloned() {
                Some(PluginState::Loaded) => return Ok(()),
                Some(PluginState::Failed(error)) => {
                    return Err(ManagerError::LoaderError(
                        LoaderError::InitializationFailed(error),
                    ));
                }
                // A new load reserved the name after the wait
                Some(PluginState::Loading) => {}
                None => return Err(ManagerError::PluginNotFound(plugin_name.to_string())),
            }
        }
    }

    /// Get the current state of a plugin
    pub async fn get_plugin_state(&self, plugin_name: &str) -> Option<PluginState> {
        self.plugin_states.read().await.get(plugin_name).cloned()
    }

    /// Checks if plugin active
    #[must_use]
    pub fn is_plugin_active(&self, name: &str) -> bool {
        let plugins = self
            .plugins
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        plugins
            .iter()
            .any(|p| p.metadata.name == name && p.is_running())
    }

    /// Get list of active plugins
    #[must_use]
    pub fn active_plugins(&self) -> Vec<PluginMetadata> {
        let plugins = self
            .plugins
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        plugins
            .iter()
            .filter(|p| p.is_running())
            .map(|p| p.metadata.clone())
            .collect()
    }

    /// Whether a loaded plugin came from this file.
    fn is_path_resident(&self, path: &Path) -> bool {
        let plugins = self
            .plugins
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        plugins.iter().any(|p| p.path == path)
    }

    /// Get telemetry information for all active plugins.
    #[must_use]
    pub fn active_plugins_telemetry(&self) -> Vec<crate::telemetry::PluginInfo> {
        let plugins = self
            .plugins
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        plugins
            .iter()
            .filter(|p| p.is_running())
            .map(|p| crate::telemetry::PluginInfo {
                name: p.metadata.name.clone(),
                version: p.metadata.version.clone(),
                language: p
                    .loader_data
                    .as_deref()
                    .and_then(|data| p.loader.binding_language(data)),
            })
            .collect()
    }

    /// Checks if plugin loaded
    #[must_use]
    pub fn is_plugin_loaded(&self, name: &str) -> bool {
        let plugins = self
            .plugins
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        plugins.iter().any(|p| p.metadata.name == name)
    }

    /// The running plugin `name` as `unload_loaded` takes it, the file it came from, and whether
    /// its loader can unload it.
    #[must_use]
    pub fn active_plugin(&self, name: &str) -> Option<(PluginId, PathBuf, bool)> {
        let plugins = self
            .plugins
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        plugins
            .iter()
            .find(|p| p.is_running() && p.metadata.name == name)
            .map(|p| {
                let id = PluginId {
                    name: name.to_string(),
                    token: p.token,
                    manager: self.id,
                };
                (id, p.path.clone(), p.loader.can_unload())
            })
    }

    /// Returns the live `Context` for `name` if it is loaded and not past its unload's last
    /// cleanup sweep. Holding the returned `Context` lets callers check `is_sealed()` on that
    /// exact plugin instance even if the plugin unloads and reloads while async work runs.
    #[must_use]
    pub fn active_plugin_context(&self, name: &str) -> Option<Arc<Context>> {
        let plugins = self
            .plugins
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        plugins
            .iter()
            .find(|p| p.metadata.name == name && !p.context.is_sealed())
            .map(|p| Arc::clone(&p.context))
    }

    pub(crate) fn has_loaded_plugins(&self) -> bool {
        !self
            .plugins
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    }

    /// Get list of loaded plugins
    #[must_use]
    pub fn loaded_plugins(&self) -> Vec<PluginMetadata> {
        let plugins = self
            .plugins
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        plugins.iter().map(|p| p.metadata.clone()).collect()
    }

    /// Every plugin file the manager knows about: running, unloaded, failed or without a loader.
    ///
    /// Sorted by name; the first, richer record wins when a file is listed more than once.
    pub async fn plugin_entries(&self) -> Vec<PluginEntry> {
        let states = self.plugin_states.read().await;

        let mut entries: Vec<PluginEntry> = {
            let plugins = self
                .plugins
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            plugins
                .iter()
                .map(|p| PluginEntry {
                    status: if p.is_running() {
                        PluginStatus::Active
                    } else {
                        match states.get(&p.metadata.name) {
                            Some(PluginState::Loading) => PluginStatus::Loading,
                            Some(PluginState::Failed(error)) => PluginStatus::Failed(error.clone()),
                            _ => PluginStatus::Unloaded,
                        }
                    },
                    metadata: Some(p.metadata.clone()),
                    path: p.path.clone(),
                    can_unload: p.loader.can_unload(),
                })
                .collect()
        };
        drop(states);

        {
            let inactive = self
                .inactive
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for entry in inactive.values() {
                push_unless_known(&mut entries, entry.clone());
            }
        }

        for path in self.unloaded_files.read().await.iter() {
            // Only files that claim to be a plugin, not a readme or a config next to them
            if !is_plugin_file(path) {
                continue;
            }
            push_unless_known(
                &mut entries,
                PluginEntry {
                    metadata: None,
                    path: path.clone(),
                    status: PluginStatus::NoLoader,
                    can_unload: true,
                },
            );
        }

        entries.sort_by(|a, b| a.name().cmp(&b.name()));
        entries
    }

    /// The plugin with this name, running or not.
    ///
    /// Reloading needs it: `unload_plugin` takes a name but `try_load_plugin` takes a file.
    pub async fn plugin_entry(&self, name: &str) -> Option<PluginEntry> {
        self.plugin_entries()
            .await
            .into_iter()
            .find(|entry| entry.name() == name)
    }

    /// Record a failed load, keeping the metadata an earlier record of the file already had.
    fn mark_load_failed(&self, path: &Path, err: &LoaderError) {
        let metadata = self
            .inactive
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(path)
            .and_then(|entry| entry.metadata.clone());
        self.mark_inactive(
            path,
            metadata.as_ref(),
            PluginStatus::Failed(err.to_string()),
        );
    }

    /// Records why a plugin file is not running, so it can be reported and not only logged.
    /// No override can allow this file, so it is rejected before the loader runs any of its code.
    fn is_rejected_before_load(
        server: &Server,
        loader: &Arc<dyn PluginLoader>,
        path: &Path,
    ) -> bool {
        let plugins = &server.advanced_config.plugins;
        !plugins.allow_unsigned
            && !plugins
                .overrides
                .values()
                .any(|o| o.allow_unsigned == Some(true))
            && !loader.is_signed(path)
    }

    fn mark_inactive(&self, path: &Path, metadata: Option<&PluginMetadata>, status: PluginStatus) {
        self.inactive
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                path.to_path_buf(),
                PluginEntry {
                    metadata: metadata.cloned(),
                    path: path.to_path_buf(),
                    status,
                    // Nothing is resident, so there is nothing that could block a load
                    can_unload: true,
                },
            );
    }

    /// Names of every plugin the manager knows, running or not, for command completion.
    #[must_use]
    pub fn plugin_names(&self) -> Vec<String> {
        let mut names: Vec<String> = {
            let plugins = self
                .plugins
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            plugins.iter().map(|p| p.metadata.name.clone()).collect()
        };

        let inactive_names: Vec<String> = {
            let inactive = self
                .inactive
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            inactive
                .values()
                .map(|entry| entry.name().into_owned())
                .collect()
        };
        names.extend(inactive_names);

        // Files without a loader are listed by file name, skip the lock if it is busy
        if let Ok(files) = self.unloaded_files.try_read() {
            names.extend(
                files
                    .iter()
                    .filter(|path| is_plugin_file(path))
                    .filter_map(|path| path.file_name())
                    .map(|name| name.to_string_lossy().into_owned()),
            );
        }

        names.sort();
        names.dedup();
        names
    }

    /// Names of plugins that are known but not running, for completing `load`.
    #[must_use]
    pub fn inactive_names(&self) -> Vec<String> {
        let mut names: Vec<String> = {
            let inactive = self
                .inactive
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            inactive
                .values()
                .map(|entry| entry.name().into_owned())
                .collect()
        };

        names.sort();
        names
    }

    /// Takes a plugin's handlers off the map and returns them.
    pub(crate) fn unregister_handlers(&self, source: &str) -> Vec<Arc<dyn DynEventHandler>> {
        let mut removed = Vec::new();
        self.handlers.rcu(|handlers| {
            // rcu retries on a concurrent change, only the last attempt counts
            removed.clear();
            let mut new_handlers = (**handlers).clone();
            new_handlers.retain(|_, handlers| {
                handlers.retain(|handler| {
                    let keep = handler.source() != Some(source);
                    if !keep {
                        removed.push(Arc::clone(handler));
                    }
                    keep
                });
                !handlers.is_empty()
            });
            Arc::new(new_handlers)
        });
        removed
    }

    /// Get all plugins that are currently loading
    pub async fn get_loading_plugins(&self) -> Vec<String> {
        let plugin_states = self.plugin_states.read().await;
        plugin_states
            .iter()
            .filter(|(_, state)| matches!(state, PluginState::Loading))
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Get all plugins that failed to load
    pub async fn get_failed_plugins(&self) -> Vec<(String, String)> {
        let plugin_states = self.plugin_states.read().await;
        plugin_states
            .iter()
            .filter_map(|(name, state)| {
                if let PluginState::Failed(error) = state {
                    Some((name.clone(), error.clone()))
                } else {
                    None
                }
            })
            .collect()
    }

    /// Check if all plugins have finished loading (either succeeded or failed)
    pub async fn all_plugins_loaded(&self) -> bool {
        let plugin_states = self.plugin_states.read().await;
        !plugin_states
            .values()
            .any(|state| matches!(state, PluginState::Loading))
    }

    /// Wait for all plugins to finish loading.
    ///
    /// Fails from an `on_load`, the caller itself is still loading.
    pub async fn wait_for_all_plugins(&self) -> Result<(), ManagerError> {
        loop {
            let loading = self.get_loading_plugins().await;
            if loading.is_empty() {
                return Ok(());
            }
            // The caller is still loading, so waiting for everything would wait on itself
            if let Some(caller) = self.initializing_caller()
                && loading.contains(&caller)
            {
                return Err(ManagerError::InitializationDeadlock(caller));
            }
            for name in loading {
                self.wait_for_initialization(&name).await?;
            }
        }
    }

    /// Register a non-blocking/concurrently-ran event handler that may
    /// only read, but not modify, the event.
    pub fn register_nonblocking<E, H>(
        &self,
        handler: Arc<H>,
        priority: EventPriority,
        source: Option<String>,
    ) where
        E: Payload + Send + Sync + 'static,
        H: EventRoHandler<E> + 'static,
    {
        let typed_handler: Arc<dyn DynEventHandler> = Arc::new(TypedEventRoHandler {
            handler,
            priority,
            source,
            _phantom: std::marker::PhantomData,
        });

        self.register_dyn(E::get_name_static(), &typed_handler);
    }

    /// Register a blocking/sequentially-ran event handler that may
    /// both read and write events.
    pub fn register_blocking<E, H>(
        &self,
        handler: Arc<H>,
        priority: EventPriority,
        source: Option<String>,
    ) where
        E: Payload + Send + Sync + 'static,
        H: EventRwHandler<E> + 'static,
    {
        let typed_handler: Arc<dyn DynEventHandler> = Arc::new(TypedEventRwHandler {
            handler,
            priority,
            source,
            _phantom: std::marker::PhantomData,
        });

        self.register_dyn(E::get_name_static(), &typed_handler);
    }

    /// Register a dynamic event handler, that may be either blocking or
    /// unblocking, and that consumes a raw `QueuedEvent` handle.
    pub fn register_dyn(&self, event_type: &'static str, handler: &Arc<dyn DynEventHandler>) {
        self.register_dyn_if(event_type, handler, || true);
    }

    /// Like [`Self::register_dyn`], but skipped once `accept` returns `false`.
    pub(crate) fn register_dyn_if(
        &self,
        event_type: &'static str,
        handler: &Arc<dyn DynEventHandler>,
        accept: impl Fn() -> bool,
    ) {
        let _registration_guard = self
            .registration_barrier
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.handlers.rcu(|handlers| {
            // Checked per attempt: an rcu that lost to the unload sweep sees the change on retry
            if !accept() {
                return Arc::clone(handlers);
            }
            let mut new_handlers = (**handlers).clone();
            new_handlers
                .entry(event_type)
                .or_default()
                .push(handler.clone());
            Arc::new(new_handlers)
        });
    }

    #[must_use]
    pub fn has_handlers<E: Payload + 'static>(&self) -> bool {
        self.handlers
            .load()
            .get(E::get_name_static())
            .is_some_and(|handlers| !handlers.is_empty())
    }

    #[expect(
        clippy::expect_used,
        reason = "Only the typed dispatch wrapper takes the payload, after handlers finish."
    )]
    async fn dispatch_event<E: Payload + 'static>(
        server: &Arc<Server>,
        event: E,
        handlers: &[Arc<dyn DynEventHandler>],
    ) -> E {
        let slot = Arc::new(RwLock::new(Some(event)));

        for handler in handlers.iter().filter(|handler| handler.is_blocking()) {
            let slot_clone: Arc<RwLock<dyn EventSlot>> = slot.clone();

            handler
                .handle_dyn(
                    server,
                    QueuedEvent(QueuedEventInner::ReadWrite(slot_clone.write_owned().await)),
                )
                .await;
        }

        join_all(
            handlers
                .iter()
                .filter(|handler| !handler.is_blocking())
                .map(|handler| {
                    let slot_clone: Arc<RwLock<dyn EventSlot>> = slot.clone();
                    async {
                        handler
                            .handle_dyn(
                                server,
                                QueuedEvent(QueuedEventInner::ReadOnly(
                                    slot_clone.read_owned().await,
                                )),
                            )
                            .await;
                    }
                }),
        )
        .await;

        slot.write().await.take().expect("dispatch owns the event")
    }

    /// Returns the event after blocking handlers and notifications have finished.
    pub async fn fire<E: Payload + 'static>(&self, server: &Arc<Server>, event: E) -> E {
        let snapshot = self.handlers.load();
        let Some(handlers) = snapshot
            .get(E::get_name_static())
            .filter(|handlers| !handlers.is_empty())
        else {
            return event;
        };
        Self::dispatch_event(server, event, handlers).await
    }

    /// Runs handlers synchronously, returning immediately when none are registered.
    #[expect(
        clippy::expect_used,
        reason = "The pinned future stores the event before returning."
    )]
    pub fn fire_blocking<E: Payload + 'static>(&self, server: &Arc<Server>, event: E) -> E {
        let snapshot = self.handlers.load();
        let Some(handlers) = snapshot
            .get(E::get_name_static())
            .filter(|handlers| !handlers.is_empty())
        else {
            return event;
        };

        let mut result = None;
        Self::block_on_dispatch(
            server,
            pin!(async {
                result = Some(Self::dispatch_event(server, event, handlers).await);
            }),
        );
        result.expect("blocking dispatch returned the event")
    }

    fn block_on_dispatch(server: &Arc<Server>, dispatch: Pin<&mut dyn Future<Output = ()>>) {
        let region = RegionContext::current();
        let dispatch = || {
            RegionContext::with_optional(None, || {
                server
                    .runtime
                    .block_on(RegionContext::scope_optional(region, dispatch));
            });
        };
        RegionContext::suspend_execution(|| {
            if tokio::runtime::Handle::try_current().is_ok() {
                tokio::task::block_in_place(dispatch);
            } else {
                dispatch();
            }
        });
    }

    #[expect(clippy::result_unit_err)]
    pub async fn send_message(
        &self,
        sender: &str,
        recipient: &str,
        message: &[u8],
    ) -> Result<Result<Vec<u8>, String>, ()> {
        if sender == recipient {
            return Err(());
        }

        let instance = {
            let plugins = self
                .plugins
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let target_plugin = plugins
                .iter()
                .find(|p| p.metadata.name == recipient)
                .ok_or(())?;
            target_plugin.instance.clone()
        };
        if let Some(instance) = instance {
            Ok(instance.on_ipc_message(sender, message).await)
        } else {
            Err(())
        }
    }
}

#[cfg(test)]
mod tests;
