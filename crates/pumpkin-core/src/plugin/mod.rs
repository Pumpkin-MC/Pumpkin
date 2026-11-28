use arc_swap::ArcSwap;
use futures::{FutureExt, future::join_all};
use loader::{LoaderError, PluginLoader, native::NativePluginLoader};
use notify::{EventKind, RecursiveMode, Watcher, event::ModifyKind};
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
use tracing::{debug, error, info, warn};

pub mod api;
pub mod cache;
pub mod loader;
/// Constants for plugin permissions.
///
/// Plugins can request these permissions in their metadata to access specific
/// host features.
pub mod permissions;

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
pub const PLUGIN_API_VERSION: u32 = 9;

const PLUGIN_DIR: &str = "./plugins";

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

/// Handlers, services and loaders taken off a plugin. Their code lives in its library.
struct Registrations {
    handlers: Vec<Arc<dyn DynEventHandler>>,
    services: Vec<Arc<dyn Payload>>,
    loaders: Vec<Arc<dyn PluginLoader>>,
}

impl Registrations {
    /// Any count above ours: a running event, a service holder, or a plugin from that loader.
    // TODO: a `Weak` upgraded between this check and the drop outlives the library. Requiring
    // no `Weak` instead would keep every plugin that holds one to its own service resident
    fn in_use(&self) -> bool {
        self.handlers.iter().any(|h| Arc::strong_count(h) > 1)
            || self.services.iter().any(|s| Arc::strong_count(s) > 1)
            || self.loaders.iter().any(|l| Arc::strong_count(l) > 1)
    }

    fn extend(&mut self, other: Self) {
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
async fn release_library(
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
    if children_unloading {
        drop(registrations);
        drop(instance);
        warn!("Plugins loaded by {name} are still unloading, keeping its library loaded");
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

/// Plugin files a watcher event wrote, spelled as the directory scan spells them. The watcher
/// reports absolute paths, and a record from the startup scan would not match one.
fn changed_plugin_files(event: &notify::Event) -> Vec<PathBuf> {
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
}

impl PendingLibrary {
    fn new(loader: &Arc<dyn PluginLoader>, data: Box<dyn Any + Send + Sync>) -> Self {
        Self {
            loader: Arc::clone(loader),
            data: Some(data),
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
}

/// Ends an unload's claim on its record, however the unload returns.
struct UnloadGuard<'a> {
    manager: &'a PluginManager,
    token: u64,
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
    /// Create a new plugin manager with the native loader and the given extra loaders
    #[must_use]
    pub fn new(extra_loaders: Vec<Arc<dyn PluginLoader>>) -> Self {
        let loaders = std::iter::once(Arc::new(NativePluginLoader) as Arc<dyn PluginLoader>)
            .chain(extra_loaders)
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
        }
    }

    /// Unload all loaded plugins
    pub async fn unload_all_plugins(self: &Arc<Self>) -> Result<(), ManagerError> {
        self.unload_active_plugins(false, |_| true).await.1
    }

    /// The active plugins matching `filter` with their files, dependents before what they depend on
    fn unload_order(&self, filter: impl Fn(&LoadedPlugin) -> bool) -> Vec<(String, PathBuf)> {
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
        match Self::topological_sort(&relations) {
            Ok(mut order) => {
                order.reverse();
                order
                    .into_iter()
                    .filter_map(|name| paths.remove(&name).map(|path| (name, path)))
                    .collect()
            }
            Err(e) => {
                warn!("Unloading plugins in listed order: {e}");
                selected
                    .into_iter()
                    .map(|(name, _, path)| (name, path))
                    .collect()
            }
        }
    }

    /// Unload the active plugins matching `filter`, reporting the first failure and the
    /// plugins whose unload completed.
    /// `keep_resident`: leave one running that became resident since `filter` ran.
    async fn unload_active_plugins(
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

    /// Loads the `unloaded` plugins of `order` again, dependencies first. One that is loaded
    /// already is left alone.
    async fn restore_plugins(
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

    /// Loaders registered by a plugin, with that plugin's name
    async fn owned_loaders(&self) -> Vec<(String, Arc<dyn PluginLoader>)> {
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
    fn resident_among(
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

    async fn resident_plugins(&self) -> HashSet<String> {
        let owned = self.owned_loaders().await;
        let plugins = self
            .plugins
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::resident_among(&plugins, &owned)
    }

    /// Forget plugin files that are gone from disk, so a rescan stops listing them.
    async fn prune_missing_files(&self) {
        self.inactive
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|path, _| path.exists());
        self.unloaded_files
            .write()
            .await
            .retain(|path| path.exists());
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
    async fn hot_reload(self: &Arc<Self>, server: &Arc<Server>, path: &Path) {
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
        match self.start_loading_plugin(server, path).await {
            Err(e) => error!("Failed to hot-reload plugin {:?}: {}", path, e),
            Ok((_, task)) if !children.is_empty() => {
                if !matches!(task.await, Ok(Ok(()))) {
                    return;
                }
                // Owners come first, but a child may depend on one found after it. Those go
                // again for as long as a pass still loads something
                let mut pending = children;
                loop {
                    let mut loaded = false;
                    let mut blocked = Vec::new();
                    for (child, child_path) in pending {
                        if self.is_plugin_loaded(&child) {
                            continue;
                        }
                        match self.try_load_plugin(server, &child_path).await {
                            Ok(_) => loaded = true,
                            Err(e @ ManagerError::DependencyError(_)) => {
                                blocked.push((child, child_path, e));
                            }
                            Err(e) => error!(
                                "Failed to reload plugin {child} after its loader's owner: {e}"
                            ),
                        }
                    }
                    if !loaded || blocked.is_empty() {
                        for (child, _, e) in blocked {
                            error!("Failed to reload plugin {child} after its loader's owner: {e}");
                        }
                        break;
                    }
                    pending = blocked
                        .into_iter()
                        .map(|(child, child_path, _)| (child, child_path))
                        .collect();
                }
            }
            Ok(_) => {}
        }
    }

    /// Active plugins loaded through `owner`'s loaders, or through theirs, owners first.
    async fn loaded_through(&self, owner: &str) -> Vec<(String, PathBuf)> {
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
                match self.start_loading_plugin(server, &path).await {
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

    /// Helper for topological sort of plugins based on dependencies
    fn topological_sort(plugins: &[(String, Vec<String>)]) -> Result<Vec<String>, String> {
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
        let mut visited = HashSet::new();
        let mut current_path = HashSet::new();
        let plugin_names: HashSet<String> = plugins.iter().map(|(n, _)| n.clone()).collect();
        let deps_map: HashMap<String, &Vec<String>> =
            plugins.iter().map(|(n, d)| (n.clone(), d)).collect();

        for (name, _) in plugins {
            visit(
                name,
                &deps_map,
                &plugin_names,
                &mut visited,
                &mut current_path,
                &mut sorted,
            )?;
        }

        Ok(sorted)
    }

    /// Ask the server owner if they allow the permissions requested by a plugin
    ///
    /// This must only be called from the main thread, because the underlying
    /// `rustyline` console handle is neither `Send` nor `Sync`. Calling it from a
    /// different thread (e.g. the hot-reload watcher task) will panic.
    ///
    /// Returns `(allowed, wait_time, cacheable)`. Non-main-thread denials are not
    /// cacheable so the user gets prompted again on the next cold load.
    #[expect(clippy::print_stdout)]
    fn ask_permission_confirmation(
        &self,
        metadata: &PluginMetadata,
    ) -> (bool, std::time::Duration, bool) {
        use colored::Colorize;

        if metadata.permissions.is_empty() {
            return (true, std::time::Duration::ZERO, true);
        }

        if std::thread::current().id() != self.main_thread_id {
            warn!(
                "Plugin \"{}\" ({}) requests permissions from a non-main thread. \
                 Permission prompts are only supported on the main thread. \
                 Denying permissions. To load this plugin interactively, restart the server.",
                metadata.name, metadata.version
            );
            return (false, Duration::ZERO, false);
        }

        let start_time = std::time::Instant::now();

        println!(
            "\n{} \"{}\" ({}) requests the following permissions:",
            "Plugin".bold(),
            metadata.name.cyan(),
            metadata.version.green()
        );
        for permission in &metadata.permissions {
            println!(
                "  - {}: {}",
                permission.yellow().bold(),
                permissions::get_permission_description(permission)
                    .unwrap_or("<unknown permission>")
                    .italic()
            );
        }

        let prompt = format!(
            "\n{} [y/N]: ",
            "Do you want to allow these permissions and load the plugin?".bold()
        );

        let mut rl_taken = if let Some(logger_option) = crate::LOGGER_IMPL.get()
            && let Some((wrapper, _, _)) = logger_option
            && let Some(rl) = wrapper.take_readline()
        {
            Some((wrapper, rl))
        } else {
            None
        };

        let result = if let Some((_, ref mut rl)) = rl_taken {
            rl.readline(&prompt).is_ok_and(|line| {
                let input = line.trim().to_lowercase();
                input == "y" || input == "yes"
            })
        } else {
            warn!(
                "Console readline is not available; cannot prompt for plugin \"{}\" permissions",
                metadata.name
            );
            false
        };

        if let Some((wrapper, rl)) = rl_taken {
            wrapper.return_readline(rl);
        }

        (result, start_time.elapsed(), true)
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
        let reserved = {
            let mut plugins = self
                .plugins
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // Same lock as the owner's children snapshot, which comes after it closes: a child
            // either shows up in it or sees the owner closed
            let owner_gone = match owner {
                None => true,
                Some(None) => false,
                Some(Some(owner)) => !plugins
                    .iter()
                    .any(|p| p.token == owner && !p.context.is_closed()),
            };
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
                    return self.start_loading_boxed(&server, &plugin_path).await;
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
            let result = INITIALIZING_PLUGIN
                .scope(
                    (manager_id, plugin_name.clone()),
                    // Called inside the block: a panic before the future exists is caught too
                    AssertUnwindSafe(async { instance.on_load(context.clone()).await })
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
                    // Last sweep: the plugin's own tasks can't register past it
                    context.seal();
                    context.unregister_commands();
                    context.unregister_permissions();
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

        let cache_path = path.join("permission_cache.json");
        let mut cache = cache::PermissionCache::load(&cache_path).await;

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

        let sorted_names = match Self::topological_sort(&metadata_list) {
            Ok(sorted) => sorted,
            Err(e) => {
                self.discard_prepared(prepared_plugins, &e).await;
                return Err(ManagerError::DependencyError(e));
            }
        };

        // Map names back to prepared plugins
        let mut plugins_map: HashMap<String, Prepared> = prepared_plugins
            .into_iter()
            .map(|(i, m, l, p)| (m.name.clone(), (i, m, l, p)))
            .collect();

        let mut total_wait_time = std::time::Duration::ZERO;

        for name in sorted_names {
            if let Some((instance, metadata, library, path)) = plugins_map.remove(&name) {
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

                let (allowed, wait_time) = self
                    .clone()
                    .check_permissions_cached(&path, &metadata, &mut cache, &cache_path, server)
                    .await;

                total_wait_time += wait_time;

                if !allowed {
                    warn!(
                        "Permission denied for plugin \"{}\", skipping loading.",
                        metadata.name
                    );
                    self.mark_inactive(&path, Some(&metadata), PluginStatus::PermissionDenied);
                    library.discard(instance).await;
                    continue;
                }

                match self
                    .spawn_plugin_initialization(server.clone(), library, instance, metadata, path)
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

    async fn check_permissions_cached(
        &self,
        path: &Path,
        metadata: &PluginMetadata,
        cache: &mut cache::PermissionCache,
        cache_path: &Path,
        server: &Arc<Server>,
    ) -> (bool, std::time::Duration) {
        let plugin_config = &server.advanced_config.plugins;
        let plugin_override = plugin_config.overrides.get(&metadata.name);

        let is_blocked = |p: &str| {
            plugin_config.blocked_permissions.iter().any(|b| b == p)
                || plugin_override.is_some_and(|o| o.blocked_permissions.iter().any(|b| b == p))
        };

        let is_pre_allowed = |p: &str| {
            plugin_config.allowed_permissions.iter().any(|a| a == p)
                || plugin_override.is_some_and(|o| o.allowed_permissions.iter().any(|a| a == p))
        };

        let effective_permissions: Vec<String> = metadata
            .permissions
            .iter()
            .filter(|p| !is_blocked(p))
            .cloned()
            .collect();

        // If all requested permissions are pre-allowed, grant without prompting
        if !effective_permissions.iter().any(|p| !is_pre_allowed(p)) {
            return (true, std::time::Duration::ZERO);
        }

        let hash = cache::calculate_hash(path).await.unwrap_or_default();

        if let Some(entry) = cache.entries.get(&hash)
            && entry.permissions_requested == metadata.permissions
        {
            info!(
                "Found cached permission decision for plugin \"{}\" (approved: {})",
                metadata.name, entry.approved
            );
            return (entry.approved, std::time::Duration::ZERO);
        }

        if !plugin_config.ask_permission_confirmation {
            info!(
                "Auto-approving permissions for plugin \"{}\" (ask_permission_confirmation is disabled)",
                metadata.name
            );
            cache.entries.insert(
                hash,
                cache::PermissionCacheEntry {
                    permissions_requested: metadata.permissions.clone(),
                    approved: true,
                },
            );
            let _ = cache.save(cache_path).await;
            return (true, std::time::Duration::ZERO);
        }

        let (allowed, wait_time, cacheable) = self.ask_permission_confirmation(metadata);
        if cacheable {
            cache.entries.insert(
                hash,
                cache::PermissionCacheEntry {
                    permissions_requested: metadata.permissions.clone(),
                    approved: allowed,
                },
            );
            let _ = cache.save(cache_path).await;
        }
        (allowed, wait_time)
    }

    // Boxed: a load turned away from a retired loader loads again through it
    fn start_loading_boxed<'a>(
        self: &'a Arc<Self>,
        server: &'a Arc<Server>,
        path: &'a Path,
    ) -> BoxFuture<'a, Result<LoadStart, ManagerError>> {
        Box::pin(self.start_loading_plugin(server, path))
    }

    /// Start loading a plugin asynchronously
    async fn start_loading_plugin(
        self: &Arc<Self>,
        server: &Arc<Server>,
        path: &Path,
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

                let (instance, metadata, loader_data) = match loader.load(path).await {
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

                let cache_path = Path::new(PLUGIN_DIR).join("permission_cache.json");
                let mut cache = cache::PermissionCache::load(&cache_path).await;

                let (allowed, _) = self
                    .check_permissions_cached(path, &metadata, &mut cache, &cache_path, server)
                    .await;

                if !allowed {
                    warn!(
                        "Permission denied for plugin \"{}\", skipping loading.",
                        metadata.name
                    );
                    self.mark_inactive(path, Some(&metadata), PluginStatus::PermissionDenied);
                    library.discard(instance).await;
                    return Err(ManagerError::LoaderError(LoaderError::RuntimeError(
                        "Permission denied".to_string(),
                    )));
                }

                return self
                    .spawn_plugin_initialization(
                        server.clone(),
                        library,
                        instance,
                        metadata,
                        path.to_path_buf(),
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
        let (id, task) = self.start_loading_plugin(server, path).await?;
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
            .any(|p| p.metadata.name == name && p.is_active && p.instance.is_some())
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
            .filter(|p| p.is_active && p.instance.is_some())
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
            .filter(|p| p.is_active && p.instance.is_some())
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
                    status: if p.is_active && p.instance.is_some() {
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

    /// Unload a plugin by name
    pub fn unload_plugin<'a>(
        self: &'a Arc<Self>,
        name: &'a str,
    ) -> BoxFuture<'a, Result<(), ManagerError>> {
        self.unload_boxed(name, None)
    }

    // Boxed: the unload task unloads children through it, an opaque future would be a cycle
    fn unload_boxed<'a>(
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
    async fn unload(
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
        let release = UNLOADING_PLUGINS.scope(unloading, async move {
            manager
                .release_claimed(&name, token, instance, context, loader, metadata, path)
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
    #[expect(clippy::too_many_arguments, reason = "the parts of the claimed record")]
    async fn release_claimed(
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
    async fn loader_owner(&self, loader: &Arc<dyn PluginLoader>) -> Option<String> {
        self.loaders
            .read()
            .await
            .iter()
            .find(|registered| Arc::ptr_eq(&registered.loader, loader))
            .and_then(|registered| registered.owner.clone())
    }

    /// Commands of a plugin from another plugin's loader run that plugin's code too.
    /// Called after `on_unload`, which can still register commands.
    fn pin_owner(&self, context: &Context, owner: Option<&str>) {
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
    async fn unload_children(self: &Arc<Self>, owner: &str) -> bool {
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
    async fn take_registrations(&self, source: &str) -> Registrations {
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
        let dispatch = || server.runtime.block_on(dispatch);
        if tokio::runtime::Handle::try_current().is_ok() {
            tokio::task::block_in_place(dispatch);
        } else {
            dispatch();
        }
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
mod tests {
    use super::*;
    use crate::plugin::api::PluginFuture;

    type Hook =
        Box<dyn Fn(Arc<Context>) -> PluginFuture<'static, Result<(), String>> + Send + Sync>;

    fn hook<F>(f: impl Fn(Arc<Context>) -> F + Send + Sync + 'static) -> Hook
    where
        F: Future<Output = Result<(), String>> + Send + 'static,
    {
        Box::new(move |context| Box::pin(f(context)))
    }

    struct Hooks {
        on_load: Hook,
        on_unload: Hook,
    }

    /// One instance per load: a loader holding it would look like a running call.
    struct TestPlugin(Arc<Hooks>);

    impl Plugin for TestPlugin {
        fn on_load(&self, context: Arc<Context>) -> PluginFuture<'_, Result<(), String>> {
            (self.0.on_load)(context)
        }

        fn on_unload(&self, context: Arc<Context>) -> PluginFuture<'_, Result<(), String>> {
            (self.0.on_unload)(context)
        }
    }

    /// Loads `<name>.test` files from memory, counting released libraries.
    #[derive(Default)]
    struct TestLoader {
        plugins: SyncMutex<HashMap<PathBuf, Arc<Hooks>>>,
        dependencies: SyncMutex<HashMap<PathBuf, Vec<String>>>,
        unloaded: AtomicU64,
        /// Without `can_unload`
        resident: bool,
    }

    impl TestLoader {
        fn add(&self, name: &str, on_load: Hook, on_unload: Hook) -> PathBuf {
            let path = PathBuf::from(format!("{name}.test"));
            self.plugins
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(path.clone(), Arc::new(Hooks { on_load, on_unload }));
            path
        }

        fn depend(&self, path: &Path, on: &str) {
            self.dependencies
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(path.to_path_buf(), vec![on.to_string()]);
        }

        fn unloaded(&self) -> u64 {
            self.unloaded.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl PluginLoader for TestLoader {
        fn load<'a>(&'a self, path: &'a Path) -> loader::PluginLoadFuture<'a> {
            Box::pin(async move {
                let hooks = self
                    .plugins
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get(path)
                    .cloned()
                    .ok_or(LoaderError::InvalidLoaderData)?;
                let plugin: Arc<dyn Plugin> = Arc::new(TestPlugin(hooks));
                let name = path.file_stem().unwrap_or_default().to_string_lossy();
                let metadata = PluginMetadata {
                    name: name.into_owned(),
                    version: "1".to_string(),
                    authors: Vec::new(),
                    description: String::new(),
                    dependencies: self
                        .dependencies
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .get(path)
                        .cloned()
                        .unwrap_or_default(),
                    permissions: Vec::new(),
                };
                Ok((plugin, metadata, Box::new(()) as Box<dyn Any + Send + Sync>))
            })
        }

        fn can_load(&self, path: &Path) -> bool {
            self.plugins
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains_key(path)
        }

        fn unload(&self, _data: Box<dyn Any + Send + Sync>) -> loader::PluginUnloadFuture<'_> {
            // Counted when it runs, not when it is created
            Box::pin(async {
                self.unloaded
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            })
        }

        fn can_unload(&self) -> bool {
            !self.resident
        }
    }

    struct TestService;

    impl Payload for TestService {
        fn get_name_static() -> &'static str {
            "test_service"
        }

        fn get_name(&self) -> &'static str {
            "test_service"
        }

        fn as_any(&self) -> &dyn Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn Any {
            self
        }
    }

    #[test]
    fn service_under_two_names_is_drained_once() {
        let payload: Arc<dyn Payload> = Arc::new(TestService);
        let mut services = Services::default();
        for name in ["one", "two"] {
            let service = Service {
                owner: "p".to_string(),
                payload: Arc::clone(&payload),
            };
            services.insert(name.to_string(), service);
        }
        drop(payload);

        let registrations = Registrations {
            handlers: Vec::new(),
            services: services.take_owned("p"),
            loaders: Vec::new(),
        };
        assert!(!registrations.in_use());
    }

    #[test]
    fn registering_a_service_again_retires_nothing() {
        let payload: Arc<dyn Payload> = Arc::new(TestService);
        let mut services = Services::default();
        for _ in 0..2 {
            let service = Service {
                owner: "p".to_string(),
                payload: Arc::clone(&payload),
            };
            services.insert("one".to_string(), service);
        }
        assert!(services.replaced.is_empty());
    }

    /// Waits on initializations that name a plugin of manager `id`.
    fn init_waits_of(id: u64) -> usize {
        INIT_WAITS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|((waiter, _), (awaited, _))| *waiter == id || *awaited == id)
            .count()
    }

    fn ok() -> Hook {
        hook(|_| async { Ok(()) })
    }

    /// A server with its world in `world`, loading plugins through `loader`.
    async fn test_server(world: &tempfile::TempDir, loader: Arc<TestLoader>) -> Arc<Server> {
        let basic = pumpkin_config::BasicConfiguration {
            default_level_name: world.path().to_string_lossy().into_owned(),
            ..Default::default()
        };
        let vanilla_data = crate::data::VanillaData {
            banned_ip_list: SyncRwLock::default(),
            banned_player_list: SyncRwLock::default(),
            operator_config: SyncRwLock::default(),
            user_cache: SyncRwLock::default(),
            whitelist_config: SyncRwLock::default(),
        };
        Server::new(
            basic,
            pumpkin_config::AdvancedConfiguration::default(),
            pumpkin_config::TelemetryConfig::default(),
            vanilla_data,
            vec![loader],
        )
        .await
        .expect("a fresh world sets up")
    }

    /// Waits for `condition`, failing the test after the drain timeout and a margin.
    async fn eventually(condition: impl Fn() -> bool) {
        let waited = tokio::time::timeout(HANDLER_DRAIN_TIMEOUT * 2, async {
            while !condition() {
                tokio::time::sleep(HANDLER_DRAIN_POLL).await;
            }
        })
        .await;
        assert!(waited.is_ok(), "condition never held");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cancelled_unload_still_releases_the_plugin() {
        let world = tempfile::tempdir().unwrap();
        let loader = Arc::new(TestLoader::default());
        let started = Arc::new(Notify::new());
        let finish = Arc::new(Notify::new());
        let (on_started, on_finish) = (Arc::clone(&started), Arc::clone(&finish));
        let path = loader.add(
            "a",
            ok(),
            hook(move |_| {
                let (started, finish) = (Arc::clone(&on_started), Arc::clone(&on_finish));
                async move {
                    started.notify_one();
                    finish.notified().await;
                    Ok(())
                }
            }),
        );
        let server = test_server(&world, Arc::clone(&loader)).await;
        let manager = &server.plugin_manager;
        assert!(manager.try_load_plugin(&server, &path).await.is_ok());

        // The caller gives up while on_unload runs
        tokio::select! {
            _ = manager.unload_plugin("a") => panic!("on_unload is still blocked"),
            () = started.notified() => {}
        }
        finish.notify_one();

        eventually(|| !manager.is_plugin_loaded("a")).await;
        assert_eq!(loader.unloaded(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn failed_owner_does_not_wait_on_a_child_waiting_for_it() {
        let world = tempfile::tempdir().unwrap();
        let loader = Arc::new(TestLoader::default());
        let child_loader = Arc::new(TestLoader::default());
        let waiting = Arc::new(Notify::new());
        let child_waiting = Arc::clone(&waiting);
        let child = child_loader.add(
            "c",
            hook(move |context| {
                let waiting = Arc::clone(&child_waiting);
                async move {
                    waiting.notify_one();
                    context
                        .plugin_manager
                        .wait_for_plugin("p")
                        .await
                        .map_err(|e| e.to_string())
                }
            }),
            ok(),
        );
        let owner_loader = SyncMutex::new(Some(Arc::clone(&child_loader)));
        let owner = loader.add(
            "p",
            hook(move |context| {
                let child_loader = owner_loader
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                let (waiting, child) = (Arc::clone(&waiting), child.clone());
                async move {
                    let Some(child_loader) = child_loader else {
                        return Err("loaded twice".to_string());
                    };
                    context.register_plugin_loader(child_loader).await;
                    // Its own task: the child's wait on this on_load is not seen as a cycle
                    let server = Arc::clone(&context.server);
                    tokio::spawn(async move {
                        server.plugin_manager.try_load_plugin(&server, &child).await
                    });
                    waiting.notified().await;
                    Err("owner fails".to_string())
                }
            }),
            ok(),
        );
        let server = test_server(&world, Arc::clone(&loader)).await;
        drop(child_loader);

        let loaded = tokio::time::timeout(
            HANDLER_DRAIN_TIMEOUT * 2,
            server.plugin_manager.try_load_plugin(&server, &owner),
        )
        .await;
        assert!(matches!(loaded, Ok(Err(_))), "owner cleanup hung");
        assert!(!server.plugin_manager.is_plugin_loaded("c"));
        assert_eq!(loader.unloaded(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn retried_files_load_after_their_dependencies() {
        let world = tempfile::tempdir().unwrap();
        let server = test_server(&world, Arc::new(TestLoader::default())).await;
        let manager = &server.plugin_manager;

        // A chain, so the set's order is almost never the dependency order
        let late = Arc::new(TestLoader::default());
        for i in 0..6 {
            let path = late.add(&format!("p{i}"), ok(), ok());
            if i > 0 {
                late.depend(&path, &format!("p{}", i - 1));
            }
            manager.unloaded_files.write().await.insert(path);
        }

        let retry = manager.add_loader(&server, late).await;
        assert!(matches!(retry, LoaderRetry::Loaded(6)));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn plugin_missing_a_dependency_loads_once_a_loader_brings_it() {
        let world = tempfile::tempdir().unwrap();
        let loader = Arc::new(TestLoader::default());
        let dependent = loader.add("c", ok(), ok());
        loader.depend(&dependent, "d");
        let server = test_server(&world, Arc::clone(&loader)).await;
        let manager = &server.plugin_manager;
        assert!(manager.try_load_plugin(&server, &dependent).await.is_err());

        let late = Arc::new(TestLoader::default());
        let dependency = late.add("d", ok(), ok());
        manager.unloaded_files.write().await.insert(dependency);
        let retry = manager.add_loader(&server, late).await;
        assert!(matches!(retry, LoaderRetry::Loaded(2)));
        assert!(manager.is_plugin_active("c"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn owner_of_a_resident_plugin_stays_in_reload_all() {
        let world = tempfile::tempdir().unwrap();
        let loader = Arc::new(TestLoader::default());
        let child_loader = Arc::new(TestLoader {
            resident: true,
            ..TestLoader::default()
        });
        let child = child_loader.add("c", ok(), ok());
        let owner_loader = SyncMutex::new(Some(child_loader));
        let owner = loader.add(
            "p",
            hook(move |context| {
                let child_loader = owner_loader
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                async move {
                    if let Some(child_loader) = child_loader {
                        context.register_plugin_loader(child_loader).await;
                    }
                    Ok(())
                }
            }),
            ok(),
        );
        let other = loader.add("q", ok(), ok());
        let server = test_server(&world, Arc::clone(&loader)).await;
        let manager = &server.plugin_manager;
        for path in [&owner, &other, &child] {
            assert!(manager.try_load_plugin(&server, path).await.is_ok());
        }

        let resident = manager.resident_plugins().await;
        assert_eq!(resident, HashSet::from(["p".to_string(), "c".to_string()]));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn owner_turned_resident_after_the_snapshot_is_kept() {
        let world = tempfile::tempdir().unwrap();
        let loader = Arc::new(TestLoader::default());
        let child_loader = Arc::new(TestLoader {
            resident: true,
            ..TestLoader::default()
        });
        let child = child_loader.add("c", ok(), ok());
        let owner_loader = SyncMutex::new(Some(child_loader));
        let owner = loader.add(
            "p",
            hook(move |context| {
                let child_loader = owner_loader
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                async move {
                    if let Some(child_loader) = child_loader {
                        context.register_plugin_loader(child_loader).await;
                    }
                    Ok(())
                }
            }),
            ok(),
        );
        let server = test_server(&world, Arc::clone(&loader)).await;
        let manager = &server.plugin_manager;
        assert!(manager.try_load_plugin(&server, &owner).await.is_ok());
        assert!(manager.resident_plugins().await.is_empty());

        // The child starts after the snapshot, before the owner is claimed
        assert!(manager.try_load_plugin(&server, &child).await.is_ok());
        assert!(manager.unload("p", None, true).await.is_ok());
        assert!(manager.is_plugin_active("p"));
        assert!(manager.is_plugin_active("c"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn child_of_an_unloading_owner_goes_to_another_loader() {
        let world = tempfile::tempdir().unwrap();
        let loader = Arc::new(TestLoader::default());
        let child_loader = Arc::new(TestLoader::default());
        let child = child_loader.add("c", ok(), ok());
        let owner_loader = SyncMutex::new(Some(Arc::clone(&child_loader)));
        let owner = loader.add(
            "p",
            hook(move |context| {
                let child_loader = owner_loader
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                async move {
                    if let Some(child_loader) = child_loader {
                        context.register_plugin_loader(child_loader).await;
                    }
                    Ok(())
                }
            }),
            ok(),
        );
        let server = test_server(&world, Arc::clone(&loader)).await;
        let manager = &server.plugin_manager;
        assert!(manager.try_load_plugin(&server, &owner).await.is_ok());

        // Where unload stands right after it closes the owner, before the children snapshot
        let context = manager
            .plugins
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|p| p.metadata.name == "p")
            .map(|p| Arc::clone(&p.context))
            .expect("p was just loaded");
        context.close();
        // Another loader for the file, the refused child goes to it
        let other = Arc::new(TestLoader::default());
        other.add("c", ok(), ok());
        manager.add_loader(&server, other).await;

        // A load that picked the loader before the close: loads skip it after
        let (instance, metadata, loader_data) = child_loader.load(&child).await.unwrap();
        let picked: Arc<dyn PluginLoader> = Arc::clone(&child_loader) as _;
        let reserved = manager
            .spawn_plugin_initialization(
                Arc::clone(&server),
                PendingLibrary::new(&picked, loader_data),
                instance,
                metadata,
                child.clone(),
            )
            .await;
        // The caller gets the load through the other loader
        let (_, task) = reserved.expect("loaded again through the other loader");
        assert!(matches!(task.await, Ok(Ok(()))));
        assert_eq!(child_loader.unloaded(), 1);
        assert!(manager.is_plugin_loaded("c"));
        assert!(!manager.unloaded_files.read().await.contains(&child));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sealed_context_refuses_commands_and_permissions() {
        let world = tempfile::tempdir().unwrap();
        let loader = Arc::new(TestLoader::default());
        let path = loader.add("a", ok(), ok());
        let server = test_server(&world, Arc::clone(&loader)).await;
        let manager = &server.plugin_manager;
        assert!(manager.try_load_plugin(&server, &path).await.is_ok());
        let context = manager
            .plugins
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|p| p.metadata.name == "a")
            .map(|p| Arc::clone(&p.context))
            .expect("a was just loaded");

        context.seal();
        context.register_command(
            crate::command::argument_builder::command("late", ""),
            "late",
        );
        assert!(!context.has_commands());
        let permission = pumpkin_util::permission::Permission::new(
            "a:late",
            "",
            pumpkin_util::permission::PermissionDefault::Allow,
        );
        assert!(context.register_permission(permission).is_err());
        assert!(!server.permission_manager.registry.has_permission("a:late"));
    }

    /// `p`, which registers `child_loader` as its loader on its first load.
    fn owner_of(loader: &TestLoader, child_loader: &Arc<TestLoader>) -> PathBuf {
        let child_loader = SyncMutex::new(Some(Arc::clone(child_loader)));
        loader.add(
            "p",
            hook(move |context| {
                let child_loader = child_loader
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                async move {
                    if let Some(child_loader) = child_loader {
                        context.register_plugin_loader(child_loader).await;
                    }
                    Ok(())
                }
            }),
            ok(),
        )
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn hot_reloaded_owner_brings_its_children_back() {
        let world = tempfile::tempdir().unwrap();
        let loader = Arc::new(TestLoader::default());
        // One child loader per load of the owner
        let mut child = PathBuf::new();
        let mut child_loaders = Vec::new();
        for _ in 0..2 {
            let child_loader = Arc::new(TestLoader::default());
            child = child_loader.add("c", ok(), ok());
            child_loaders.push(child_loader);
        }
        let owner = loader.add(
            "p",
            registers_one_of(Arc::new(SyncMutex::new(child_loaders))),
            ok(),
        );
        let server = test_server(&world, Arc::clone(&loader)).await;
        let manager = &server.plugin_manager;
        assert!(manager.try_load_plugin(&server, &owner).await.is_ok());
        assert!(manager.try_load_plugin(&server, &child).await.is_ok());

        manager.hot_reload(&server, &owner).await;
        eventually(|| manager.is_plugin_active("p")).await;
        assert!(manager.is_plugin_active("c"));
    }

    /// A loader hook handing out one of `loaders` per load.
    fn registers_one_of(loaders: Arc<SyncMutex<Vec<Arc<TestLoader>>>>) -> Hook {
        hook(move |context| {
            let loader = loaders.lock().unwrap_or_else(PoisonError::into_inner).pop();
            async move {
                if let Some(loader) = loader {
                    context.register_plugin_loader(loader).await;
                }
                Ok(())
            }
        })
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn hot_reloaded_owner_brings_back_a_child_depending_on_a_later_one() {
        let world = tempfile::tempdir().unwrap();
        let loader = Arc::new(TestLoader::default());
        // p loads q and d, q loads c, d depends on c. Fresh loaders per load of their owner
        let outer: Arc<SyncMutex<Vec<Arc<TestLoader>>>> = Arc::default();
        let inner: Arc<SyncMutex<Vec<Arc<TestLoader>>>> = Arc::default();
        let (mut q, mut d, mut c) = (PathBuf::new(), PathBuf::new(), PathBuf::new());
        for _ in 0..2 {
            let p_loader = Arc::new(TestLoader::default());
            q = p_loader.add("q", registers_one_of(Arc::clone(&inner)), ok());
            d = p_loader.add("d", ok(), ok());
            p_loader.depend(&d, "c");
            let q_loader = Arc::new(TestLoader::default());
            c = q_loader.add("c", ok(), ok());
            outer
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(p_loader);
            inner
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(q_loader);
        }
        let owner = loader.add("p", registers_one_of(outer), ok());
        let server = test_server(&world, Arc::clone(&loader)).await;
        let manager = &server.plugin_manager;
        for path in [&owner, &q, &c, &d] {
            assert!(manager.try_load_plugin(&server, path).await.is_ok());
        }

        manager.hot_reload(&server, &owner).await;
        for name in ["p", "q", "c", "d"] {
            assert!(manager.is_plugin_active(name), "{name} is not back");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn owner_unload_waits_for_a_failed_child_cleanup() {
        let world = tempfile::tempdir().unwrap();
        let loader = Arc::new(TestLoader::default());
        let child_loader = Arc::new(TestLoader::default());
        let (started, finish) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let (on_started, on_finish) = (Arc::clone(&started), Arc::clone(&finish));
        let child = child_loader.add(
            "c",
            hook(|context| async move {
                // Its code stays in the tree, so p's library stays for good
                context.register_command(
                    crate::command::argument_builder::command("late", ""),
                    "late",
                );
                Err("child fails".to_string())
            }),
            hook(move |_| {
                let (started, finish) = (Arc::clone(&on_started), Arc::clone(&on_finish));
                async move {
                    started.notify_one();
                    finish.notified().await;
                    Ok(())
                }
            }),
        );
        let owner = owner_of(&loader, &child_loader);
        let server = test_server(&world, Arc::clone(&loader)).await;
        // A loader held from outside counts as in use
        drop(child_loader);
        assert!(
            server
                .plugin_manager
                .try_load_plugin(&server, &owner)
                .await
                .is_ok()
        );

        let loading = Arc::clone(&server);
        tokio::spawn(async move {
            loading
                .plugin_manager
                .try_load_plugin(&loading, &child)
                .await
        });
        started.notified().await;

        // The child's commands pin p, so p's library must stay
        let unloading = Arc::clone(&server);
        let unload = tokio::spawn(async move { unloading.plugin_manager.unload_plugin("p").await });
        // Lets p's unload reach the child before its cleanup goes on
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            !unload.is_finished(),
            "p's unload did not wait for the child"
        );

        finish.notify_one();
        let unload = unload.await;
        assert!(
            matches!(&unload, Ok(Err(e)) if e.is_library_in_use()),
            "{unload:?}"
        );
        assert_eq!(loader.unloaded(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn child_waiting_on_the_unloading_caller_is_unloaded_later() {
        let world = tempfile::tempdir().unwrap();
        let loader = Arc::new(TestLoader::default());
        let child_loader = Arc::new(TestLoader::default());
        let child = child_loader.add(
            "c",
            hook(|context| async move {
                context
                    .plugin_manager
                    .wait_for_initialization("x")
                    .await
                    .map_err(|e| e.to_string())
            }),
            ok(),
        );
        let owner = owner_of(&loader, &child_loader);
        let unloaded = Arc::new(SyncMutex::new(None));
        let result = Arc::clone(&unloaded);
        let caller = loader.add(
            "x",
            hook(move |context| {
                let (result, child) = (Arc::clone(&result), child.clone());
                async move {
                    let manager = Arc::clone(&context.plugin_manager);
                    let server = Arc::clone(&context.server);
                    // Its own task: the child's wait on this on_load is not seen as a cycle
                    tokio::spawn(async move {
                        server.plugin_manager.try_load_plugin(&server, &child).await
                    });
                    eventually(|| init_waits_of(manager.id) > 0).await;
                    // The child's unload waits on this on_load, so it is a cycle here
                    let started = std::time::Instant::now();
                    let unload = manager.unload_plugin("p").await;
                    *result.lock().unwrap_or_else(PoisonError::into_inner) =
                        Some((unload, started.elapsed()));
                    Ok(())
                }
            }),
            ok(),
        );
        let server = test_server(&world, Arc::clone(&loader)).await;
        let manager = &server.plugin_manager;
        assert!(manager.try_load_plugin(&server, &owner).await.is_ok());
        assert!(manager.try_load_plugin(&server, &caller).await.is_ok());

        let (unload, took) = unloaded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .expect("x unloaded p");
        // Kept for the deferred child right away, not after the drain timed out
        assert!(took < HANDLER_DRAIN_TIMEOUT, "took {took:?}");
        assert!(unload.is_err_and(|e| e.is_library_in_use()));
        assert_eq!(
            loader.unloaded(),
            0,
            "p released under an initializing child"
        );
        eventually(|| !manager.is_plugin_loaded("c")).await;
        eventually(|| child_loader.unloaded() == 1).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn retried_child_waiting_on_its_owner_does_not_hang() {
        let world = tempfile::tempdir().unwrap();
        let loader = Arc::new(TestLoader::default());
        let child_loader = Arc::new(TestLoader::default());
        let child = child_loader.add(
            "c",
            hook(|context| async move {
                context
                    .plugin_manager
                    .wait_for_initialization("p")
                    .await
                    .map_err(|e| e.to_string())
            }),
            ok(),
        );
        let owner = owner_of(&loader, &child_loader);
        let server = test_server(&world, Arc::clone(&loader)).await;
        let manager = &server.plugin_manager;
        // No loader for it yet, so it waits for one
        assert!(manager.try_load_plugin(&server, &child).await.is_err());

        // p's on_load adds the loader, which retries c, and c waits on p
        let loaded = tokio::time::timeout(
            HANDLER_DRAIN_TIMEOUT,
            manager.try_load_plugin(&server, &owner),
        )
        .await;
        assert!(matches!(loaded, Ok(Ok(_))), "{loaded:?}");
        // c's wait on p ends once p is loaded, it is not refused as a cycle
        eventually(|| manager.is_plugin_active("c")).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unloading_an_old_load_does_not_wait_on_a_new_one() {
        let world = tempfile::tempdir().unwrap();
        let loader = Arc::new(TestLoader::default());
        let (release, first) = (Arc::new(Notify::new()), Arc::new(AtomicBool::new(true)));
        let (on_release, on_first) = (Arc::clone(&release), Arc::clone(&first));
        let path = loader.add(
            "a",
            hook(move |_| {
                let (release, first) = (Arc::clone(&on_release), Arc::clone(&on_first));
                async move {
                    // The second load stays in on_load until released
                    if !first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                        release.notified().await;
                    }
                    Ok(())
                }
            }),
            ok(),
        );
        let server = test_server(&world, Arc::clone(&loader)).await;
        let manager = &server.plugin_manager;
        let old = manager.try_load_plugin(&server, &path).await.unwrap();
        manager.unload_plugin("a").await.unwrap();
        let (_, task) = manager.start_loading_plugin(&server, &path).await.unwrap();

        let unload =
            tokio::time::timeout(Duration::from_secs(1), manager.unload_loaded(&old)).await;
        assert!(
            matches!(unload, Ok(Err(ManagerError::PluginNotFound(_)))),
            "{unload:?}"
        );
        release.notify_one();
        assert!(matches!(task.await, Ok(Ok(()))));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn replacement_unloading_its_predecessor_is_not_a_deadlock() {
        let world = tempfile::tempdir().unwrap();
        let loader = Arc::new(TestLoader::default());
        let old: Arc<SyncMutex<Option<PluginId>>> = Arc::default();
        let result = Arc::new(SyncMutex::new(None));
        let (on_old, on_result) = (Arc::clone(&old), Arc::clone(&result));
        let path = loader.add(
            "a",
            hook(move |context| {
                let old = on_old
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                let result = Arc::clone(&on_result);
                async move {
                    // The second load unloads the first, which is gone already
                    if let Some(old) = old {
                        let unload = context.plugin_manager.unload_loaded(&old).await;
                        *result.lock().unwrap_or_else(PoisonError::into_inner) = Some(unload);
                    }
                    Ok(())
                }
            }),
            ok(),
        );
        let server = test_server(&world, Arc::clone(&loader)).await;
        let manager = &server.plugin_manager;
        let first = manager.try_load_plugin(&server, &path).await.unwrap();
        manager.unload_plugin("a").await.unwrap();
        *old.lock().unwrap_or_else(PoisonError::into_inner) = Some(first);
        assert!(manager.try_load_plugin(&server, &path).await.is_ok());

        let unload = result.lock().unwrap_or_else(PoisonError::into_inner).take();
        assert!(
            matches!(unload, Some(Err(ManagerError::PluginNotFound(_)))),
            "{unload:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn retried_child_depending_on_its_owner_loads() {
        let world = tempfile::tempdir().unwrap();
        let loader = Arc::new(TestLoader::default());
        let child_loader = Arc::new(TestLoader::default());
        let child = child_loader.add("c", ok(), ok());
        child_loader.depend(&child, "p");
        let retry = Arc::new(SyncMutex::new(None));
        let (on_retry, owner_loader) = (Arc::clone(&retry), Arc::clone(&child_loader));
        let owner = loader.add(
            "p",
            hook(move |context| {
                let (retry, child_loader) = (Arc::clone(&on_retry), Arc::clone(&owner_loader));
                async move {
                    let added = context.register_plugin_loader(child_loader).await;
                    *retry.lock().unwrap_or_else(PoisonError::into_inner) = Some(added);
                    Ok(())
                }
            }),
            ok(),
        );
        let server = test_server(&world, Arc::clone(&loader)).await;
        let manager = &server.plugin_manager;
        // No loader for it yet, so it waits for one
        assert!(manager.try_load_plugin(&server, &child).await.is_err());

        assert!(manager.try_load_plugin(&server, &owner).await.is_ok());
        assert_eq!(
            retry.lock().unwrap_or_else(PoisonError::into_inner).take(),
            Some(LoaderRetry::Pending)
        );
        // c's dependency on p is met once p is loaded
        eventually(|| manager.is_plugin_active("c")).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn loader_is_registered_once() {
        let world = tempfile::tempdir().unwrap();
        let loader = Arc::new(TestLoader::default());
        let server = test_server(&world, Arc::clone(&loader)).await;
        let manager = &server.plugin_manager;
        let other = Arc::new(TestLoader::default());
        other.add("c", ok(), ok());
        let added = manager.add_loader(&server, Arc::clone(&other) as _).await;
        assert_eq!(added, LoaderRetry::Loaded(0));
        let again = manager.add_loader(&server, other).await;
        assert_eq!(again, LoaderRetry::Refused);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn failed_child_of_a_resident_loader_keeps_its_owner() {
        let world = tempfile::tempdir().unwrap();
        let loader = Arc::new(TestLoader::default());
        let child_loader = Arc::new(TestLoader {
            resident: true,
            ..TestLoader::default()
        });
        let child = child_loader.add(
            "c",
            hook(|_| async { Err("child fails".to_string()) }),
            ok(),
        );
        let owner = owner_of(&loader, &child_loader);
        let server = test_server(&world, Arc::clone(&loader)).await;
        // A loader held from outside counts as in use
        drop(child_loader);
        let manager = &server.plugin_manager;
        assert!(manager.try_load_plugin(&server, &owner).await.is_ok());
        assert!(manager.try_load_plugin(&server, &child).await.is_err());

        // The child's leaked runtime may still run the loader's code, which is p's
        let unload = manager.unload_plugin("p").await;
        assert!(unload.is_err_and(|e| e.is_library_in_use()));
        assert_eq!(loader.unloaded(), 0);
    }

    #[tokio::test]
    async fn same_named_plugin_of_another_manager_is_not_a_deadlock() {
        let manager = Arc::new(PluginManager::new(Vec::new()));
        let other = PluginManager::new(Vec::new());
        manager
            .plugin_states
            .write()
            .await
            .insert("a".to_string(), PluginState::Loading);

        // other's "a" loading does not make waiting on this manager's "a" a self-wait
        INITIALIZING_PLUGIN
            .scope((other.id, "a".to_string()), async {
                // Polled on this task, so the wait sees other's scope
                let mut wait = std::pin::pin!(manager.wait_for_all_plugins());
                assert!(futures::poll!(&mut wait).is_pending());
                manager
                    .plugin_states
                    .write()
                    .await
                    .insert("a".to_string(), PluginState::Loaded);
                manager.state_notify.notify_waiters();
                assert!(matches!(wait.await, Ok(())));
            })
            .await;
    }

    #[tokio::test]
    async fn on_load_wait_cycles_fail_instead_of_hanging() {
        let manager = Arc::new(PluginManager::new(Vec::new()));
        let mut states = manager.plugin_states.write().await;
        states.insert("a".to_string(), PluginState::Loading);
        states.insert("b".to_string(), PluginState::Loading);
        drop(states);

        // An on_load waiting on itself
        let own = INITIALIZING_PLUGIN
            .scope(
                (manager.id, "a".to_string()),
                manager.wait_for_initialization("a"),
            )
            .await;
        assert!(matches!(own, Err(ManagerError::InitializationDeadlock(_))));

        // b's on_load waits on a, so a's on_load must not wait on b
        let waiting = Arc::clone(&manager);
        let b_waits_on_a = tokio::spawn(
            INITIALIZING_PLUGIN.scope((manager.id, "b".to_string()), async move {
                waiting.wait_for_initialization("a").await
            }),
        );
        eventually(|| init_waits_of(manager.id) > 0).await;
        let mutual = tokio::time::timeout(
            HANDLER_DRAIN_TIMEOUT,
            INITIALIZING_PLUGIN.scope(
                (manager.id, "a".to_string()),
                manager.wait_for_initialization("b"),
            ),
        )
        .await;
        assert!(matches!(
            mutual,
            Ok(Err(ManagerError::InitializationDeadlock(_)))
        ));

        // Once a finishes, b's wait ends and leaves no edge behind
        manager
            .plugin_states
            .write()
            .await
            .insert("a".to_string(), PluginState::Loaded);
        manager.state_notify.notify_waiters();
        assert!(matches!(
            tokio::time::timeout(HANDLER_DRAIN_TIMEOUT, b_waits_on_a).await,
            Ok(Ok(Ok(())))
        ));
        assert_eq!(init_waits_of(manager.id), 0);
    }

    #[tokio::test]
    async fn on_load_wait_cycles_across_managers_fail() {
        let first = Arc::new(PluginManager::new(Vec::new()));
        let second = Arc::new(PluginManager::new(Vec::new()));
        for manager in [&first, &second] {
            manager
                .plugin_states
                .write()
                .await
                .insert("p".to_string(), PluginState::Loading);
        }

        // first's p waits on second's p, so second's p must not wait on first's
        let awaited = Arc::clone(&second);
        let waiting = tokio::spawn(
            INITIALIZING_PLUGIN.scope((first.id, "p".to_string()), async move {
                awaited.wait_for_initialization("p").await
            }),
        );
        eventually(|| init_waits_of(second.id) > 0).await;
        let mutual = tokio::time::timeout(
            HANDLER_DRAIN_TIMEOUT,
            INITIALIZING_PLUGIN.scope(
                (second.id, "p".to_string()),
                first.wait_for_initialization("p"),
            ),
        )
        .await;
        assert!(matches!(
            mutual,
            Ok(Err(ManagerError::InitializationDeadlock(_)))
        ));

        second
            .plugin_states
            .write()
            .await
            .insert("p".to_string(), PluginState::Loaded);
        second.state_notify.notify_waiters();
        assert!(matches!(
            tokio::time::timeout(HANDLER_DRAIN_TIMEOUT, waiting).await,
            Ok(Ok(Ok(())))
        ));
    }

    use crate::plugin::events::server::ServerTickStartEvent;

    #[tokio::test]
    async fn queued_event_survives_caller_cancellation() {
        let (submitted, queued) = tokio::sync::oneshot::channel();
        let caller = tokio::spawn(async move {
            let slot = Arc::new(RwLock::new(Some(ServerTickStartEvent::new(3))));
            let slot_clone: Arc<RwLock<dyn EventSlot>> = slot.clone();
            let handle = QueuedEvent(QueuedEventInner::ReadWrite(
                slot_clone.try_write_owned().unwrap(),
            ));
            assert!(submitted.send(handle).is_ok());
            std::future::pending::<()>().await;
            drop(slot);
        });

        let mut handle = queued.await.unwrap();
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());
        handle.write::<ServerTickStartEvent>().unwrap().tick = 4;
        assert_eq!(handle.read::<ServerTickStartEvent>().unwrap().tick, 4);
    }

    #[tokio::test]
    async fn queued_event_shares_edits_and_expires_after_dispatch() {
        let slot = Arc::new(RwLock::new(Some(ServerTickStartEvent::new(1))));

        {
            let mut blocking = QueuedEvent(QueuedEventInner::ReadWrite(
                (slot.clone() as Arc<RwLock<dyn EventSlot>>)
                    .write_owned()
                    .await,
            ));

            blocking.write::<ServerTickStartEvent>().unwrap().tick = 2;
        };

        {
            let mut notification = QueuedEvent(QueuedEventInner::ReadOnly(
                (slot.clone() as Arc<RwLock<dyn EventSlot>>)
                    .read_owned()
                    .await,
            ));

            assert!(notification.write::<ServerTickStartEvent>().is_none());
            assert_eq!(notification.read::<ServerTickStartEvent>().unwrap().tick, 2);
        };

        {
            let mut guard = slot.write().await;
            let event = guard.payload_mut().unwrap();
            event
                .as_any_mut()
                .downcast_mut::<ServerTickStartEvent>()
                .unwrap()
                .tick = 3;
        };

        {
            let guard = slot.read().await;
            let event = guard.payload().unwrap();
            assert_eq!(
                event
                    .as_any()
                    .downcast_ref::<ServerTickStartEvent>()
                    .unwrap()
                    .tick,
                3
            );
        };

        {
            let notification = QueuedEvent(QueuedEventInner::ReadOnly(
                (slot.clone() as Arc<RwLock<dyn EventSlot>>)
                    .read_owned()
                    .await,
            ));

            assert_eq!(notification.read::<ServerTickStartEvent>().unwrap().tick, 3);
        };

        assert_eq!(slot.write().await.take().unwrap().tick, 3);

        {
            let notification = QueuedEvent(QueuedEventInner::ReadOnly(
                (slot.clone() as Arc<RwLock<dyn EventSlot>>)
                    .read_owned()
                    .await,
            ));
            assert!(notification.read::<ServerTickStartEvent>().is_none());
        };

        {
            let mut blocking = QueuedEvent(QueuedEventInner::ReadWrite(
                (slot.clone() as Arc<RwLock<dyn EventSlot>>)
                    .write_owned()
                    .await,
            ));

            assert!(blocking.write::<ServerTickStartEvent>().is_none());
        };
        assert!(slot.read().await.payload().is_none());
    }

    #[tokio::test]
    async fn topological_sort() {
        let plugins = vec![
            ("A".to_string(), vec!["B".to_string()]),
            ("B".to_string(), vec!["C".to_string()]),
            ("C".to_string(), vec![]),
        ];
        let sorted = PluginManager::topological_sort(&plugins).unwrap();
        assert_eq!(sorted, vec!["C", "B", "A"]);

        let plugins_complex = vec![
            ("A".to_string(), vec!["B".to_string(), "C".to_string()]),
            ("B".to_string(), vec!["D".to_string()]),
            ("C".to_string(), vec!["D".to_string()]),
            ("D".to_string(), vec![]),
        ];
        let sorted = PluginManager::topological_sort(&plugins_complex).unwrap();
        // Multiple valid sorts possible, but D must be before B and C, and B, C must be before A.
        assert_eq!(sorted[0], "D");
        assert!(sorted[1] == "B" || sorted[1] == "C");
        assert!(sorted[2] == "B" || sorted[2] == "C");
        assert_eq!(sorted[3], "A");

        let plugins_circular = vec![
            ("A".to_string(), vec!["B".to_string()]),
            ("B".to_string(), vec!["A".to_string()]),
        ];
        assert!(PluginManager::topological_sort(&plugins_circular).is_err());

        let plugins_missing = vec![("A".to_string(), vec!["B".to_string()])];
        assert!(PluginManager::topological_sort(&plugins_missing).is_err());
    }
}
