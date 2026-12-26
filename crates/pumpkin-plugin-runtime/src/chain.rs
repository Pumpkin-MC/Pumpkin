use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap},
    future::{Future, poll_fn},
    mem,
    pin::pin,
    sync::{
        Arc, Mutex, OnceLock, PoisonError, Weak,
        atomic::{AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use wasmtime::component::{TaskGroupHook, TaskGroupId};

pub const MAX_SYNC_REENTRY_DEPTH: usize = 64;

/// How long work that outlives its root keeps the root's admission. After that the chain
/// loses it: a worker that never returns cannot hold every Store sharing the policy, and its
/// later callbacks wait for admission like any new root.
pub const DETACHED_ADMISSION_GRACE: Duration = Duration::from_secs(5);

static NEXT_ROOT_ADMISSION_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug)]
pub struct RootAdmission {
    state: Arc<RootAdmissionState>,
}

#[derive(Debug)]
struct RootAdmissionState {
    id: u64,
    next_chain_id: AtomicU64,
    /// The chain holding the permit. Empty once its last lease is gone or its grace after
    /// the root ended ran out, so a copied context of a finished chain is not admitted.
    holder: Mutex<Weak<ChainHold>>,
    gate: Arc<Semaphore>,
    /// See [`DETACHED_ADMISSION_GRACE`].
    detached_grace: Duration,
    deadlines: OnceLock<mpsc::Sender<(Instant, Weak<ChainHold>)>>,
}

/// One root's admission. The permit is released when the last lease drops, or when the
/// chain's grace after its root ended runs out.
struct ChainHold {
    context: ReentryContext,
    acquired_at: Instant,
    state: Arc<RootAdmissionState>,
    permit: Mutex<Option<OwnedSemaphorePermit>>,
}

/// A lease on a root's admission. The root and every piece of accepted work that
/// carries its chain hold one, so that work can finish its descendant calls after the
/// root returned, for up to [`DETACHED_ADMISSION_GRACE`], while independent roots wait.
pub struct RootAdmissionGuard {
    hold: Arc<ChainHold>,
    /// Whether this is the root's own guard, whose drop starts the grace of its leases.
    root: bool,
}

impl RootAdmission {
    pub fn new() -> Self {
        Self::with_detached_grace(DETACHED_ADMISSION_GRACE)
    }

    pub fn with_detached_grace(detached_grace: Duration) -> Self {
        Self {
            state: Arc::new(RootAdmissionState {
                id: NEXT_ROOT_ADMISSION_ID.fetch_add(1, Ordering::Relaxed),
                next_chain_id: AtomicU64::new(1),
                holder: Mutex::new(Weak::new()),
                gate: Arc::new(Semaphore::new(1)),
                detached_grace,
                deadlines: OnceLock::new(),
            }),
        }
    }

    pub fn root_context(&self) -> ReentryContext {
        ReentryContext {
            admission_id: self.state.id,
            chain_id: self.state.next_chain_id.fetch_add(1, Ordering::Relaxed),
            depth: 0,
            packet_writer: None,
        }
    }

    /// A lease on the admission when `context` belongs to the chain holding it.
    pub fn lease(&self, context: ReentryContext) -> Option<RootAdmissionGuard> {
        if context.admission_id != self.state.id {
            return None;
        }
        let hold = self
            .state
            .holder
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .upgrade()?;
        (hold.context.chain_id == context.chain_id)
            .then_some(RootAdmissionGuard { hold, root: false })
    }

    pub async fn acquire_root(&self) -> wasmtime::Result<RootAdmissionGuard> {
        let context = self.root_context();
        let waiting_since = Instant::now();
        tracing::trace!(
            wasm_plugin_admission_id = context.admission_id,
            wasm_plugin_chain_id = context.chain_id,
            "Waiting for legacy Wasm plugin root admission"
        );

        let permit = Arc::clone(&self.state.gate)
            .acquire_owned()
            .await
            .map_err(|_| wasmtime::Error::msg("Wasm plugin root admission is closed"))?;
        let acquired_at = Instant::now();
        tracing::trace!(
            wasm_plugin_admission_id = context.admission_id,
            wasm_plugin_chain_id = context.chain_id,
            wasm_plugin_admission_wait_micros =
                acquired_at.duration_since(waiting_since).as_micros(),
            "Acquired legacy Wasm plugin root admission"
        );

        let hold = Arc::new(ChainHold {
            context,
            acquired_at,
            state: Arc::clone(&self.state),
            permit: Mutex::new(Some(permit)),
        });
        *self
            .state
            .holder
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(&hold);
        Ok(RootAdmissionGuard { hold, root: true })
    }
}

impl RootAdmissionGuard {
    pub fn is_current(&self) -> bool {
        let holder = self
            .hold
            .state
            .holder
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        std::ptr::eq(holder.as_ptr(), Arc::as_ptr(&self.hold))
    }

    pub fn context(&self) -> ReentryContext {
        self.hold.context
    }
}

impl Clone for RootAdmissionGuard {
    fn clone(&self) -> Self {
        Self {
            hold: Arc::clone(&self.hold),
            root: false,
        }
    }
}

impl Drop for RootAdmissionGuard {
    fn drop(&mut self) {
        if !self.root {
            return;
        }
        let state = &self.hold.state;
        let outlived = {
            let mut holder = state.holder.lock().unwrap_or_else(PoisonError::into_inner);
            // Leases are only taken under this lock, so the count cannot grow while it is held.
            let outlived = Arc::strong_count(&self.hold) > 1;
            if !outlived && std::ptr::eq(holder.as_ptr(), Arc::as_ptr(&self.hold)) {
                // Nothing outlived the root, and nothing may join its chain from now on.
                *holder = Weak::new();
            }
            outlived
        };
        if outlived {
            // Leases still out belong to work that outlived the root: give it a grace period.
            self.hold.schedule_revocation();
        }
        #[cfg(test)]
        if let Some(hook) = BEFORE_ROOT_RELEASE.take() {
            hook();
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Runs on this thread between a root guard's decision and the release of its hold.
    static BEFORE_ROOT_RELEASE: RefCell<Option<Box<dyn FnOnce()>>> = RefCell::new(None);
}

/// Runs `hook` the next time a root guard on this thread is dropped, right before its hold
/// is released, where a concurrent lease could slip in.
#[cfg(test)]
pub fn before_root_release(hook: impl FnOnce() + 'static) {
    BEFORE_ROOT_RELEASE.set(Some(Box::new(hook)));
}

impl ChainHold {
    // Stores sharing a policy may use different runtimes, including ones without timers.
    // Start one worker on the first detached lease. It exits with the policy.
    fn schedule_revocation(self: &Arc<Self>) {
        let deadline = Instant::now() + self.state.detached_grace;
        let deadlines = self.state.deadlines.get_or_init(|| {
            let (tx, rx) = mpsc::channel();
            if let Err(error) = std::thread::Builder::new()
                .name("plugin-admission".into())
                .spawn(move || Self::watch_deadlines(&rx))
            {
                tracing::error!(%error, "Could not start plugin admission timer");
            }
            tx
        });
        if deadlines.send((deadline, Arc::downgrade(self))).is_err() {
            self.revoke();
        }
    }

    fn watch_deadlines(rx: &mpsc::Receiver<(Instant, Weak<Self>)>) {
        while let Ok((mut deadline, mut hold)) = rx.recv() {
            // There is only one permit. A new deadline supersedes a released chain.
            while let Ok(next) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                (deadline, hold) = next;
            }
            if let Some(hold) = hold.upgrade() {
                hold.revoke();
            }
        }
    }

    /// Takes the admission from this chain: no new work joins it, and the next root may
    /// start. Work already running in the chain keeps running.
    fn revoke(&self) {
        {
            let mut holder = self
                .state
                .holder
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if std::ptr::eq(holder.as_ptr(), self) {
                *holder = Weak::new();
            }
        }
        let permit = self
            .permit
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(permit) = permit {
            tracing::debug!(
                wasm_plugin_admission_id = self.context.admission_id,
                wasm_plugin_chain_id = self.context.chain_id,
                wasm_plugin_admission_held_micros = self.acquired_at.elapsed().as_micros(),
                "Revoking legacy Wasm plugin root admission from work that outlived its root"
            );
            drop(permit);
        }
    }
}

impl Drop for ChainHold {
    fn drop(&mut self) {
        tracing::trace!(
            wasm_plugin_admission_id = self.context.admission_id,
            wasm_plugin_chain_id = self.context.chain_id,
            wasm_plugin_admission_held_micros = self.acquired_at.elapsed().as_micros(),
            "Releasing legacy Wasm plugin root admission"
        );
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ReentryContext {
    pub admission_id: u64,
    pub chain_id: u64,
    pub depth: usize,
    pub packet_writer: Option<PacketWriter>,
}

impl ReentryContext {
    /// The context of the running guest call. Host imports are polled by the Store driver
    /// outside the call's task-local scope, so there it is a child of the guest call that made
    /// the import, possibly beyond the depth limit (see [`Self::within_depth_limit`]).
    pub fn current() -> Option<Self> {
        REENTRY_CONTEXT
            .try_with(|scoped| scoped.map(|scoped| scoped.context))
            .unwrap_or_else(|_| {
                let context = Self::importing_guest()?;
                Some(Self {
                    depth: context.depth + 1,
                    ..context
                })
            })
    }

    /// The context for host work started on behalf of the current guest call: one level
    /// deeper, so every import into another guest consumes a depth level. Host work an
    /// import already started keeps its context, so an import consumes one level however
    /// many host helpers it passes through.
    pub fn for_import() -> wasmtime::Result<Option<Self>> {
        match REENTRY_CONTEXT.try_with(|scoped| *scoped) {
            Ok(Some(Scoped {
                context,
                import: true,
            })) => Ok(Some(context)),
            Ok(scoped) => scoped.map(|scoped| scoped.context.child()).transpose(),
            Err(_) => Self::importing_guest().map(Self::child).transpose(),
        }
    }

    /// The guest call whose task group the polling driver has entered: the one that made the
    /// import being polled, including its subtasks that outlive it.
    fn importing_guest() -> Option<Self> {
        DRIVER_REENTRY.with_borrow(|reentry| reentry.as_ref()?.entered_context())
    }

    pub fn child(self) -> wasmtime::Result<Self> {
        Self {
            depth: self.depth + 1,
            ..self
        }
        .within_depth_limit()
    }

    pub fn within_depth_limit(self) -> wasmtime::Result<Self> {
        if self.depth > MAX_SYNC_REENTRY_DEPTH {
            return Err(wasmtime::Error::msg(format!(
                "Wasm plugin synchronous reentry exceeded the maximum depth of {MAX_SYNC_REENTRY_DEPTH}"
            )));
        }
        Ok(self)
    }
}

/// A packet writer awaiting a guest callback. The context carrying it can outlive the
/// callback, e.g. in a guest task the callback abandoned, so it names the wait as well.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct PacketWriter {
    id: u64,
    callback: u64,
}

static NEXT_WRITER_CALLBACK: AtomicU64 = AtomicU64::new(0);
static WAITING_WRITER_CALLBACKS: Mutex<BTreeSet<u64>> = Mutex::new(BTreeSet::new());

fn waiting_callbacks() -> std::sync::MutexGuard<'static, BTreeSet<u64>> {
    WAITING_WRITER_CALLBACKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Marks writer `id` as waiting on a guest callback until dropped.
pub struct WriterCallback(PacketWriter);

impl WriterCallback {
    pub fn wait(id: u64) -> Self {
        let callback = NEXT_WRITER_CALLBACK.fetch_add(1, Ordering::Relaxed);
        waiting_callbacks().insert(callback);
        Self(PacketWriter { id, callback })
    }

    pub const fn writer(&self) -> PacketWriter {
        self.0
    }
}

impl Drop for WriterCallback {
    fn drop(&mut self) {
        waiting_callbacks().remove(&self.0.callback);
    }
}

/// Returns the writer awaiting the active guest call, if it was invoked by a packet callback
/// the writer still waits on.
#[must_use]
pub fn current_packet_writer() -> Option<u64> {
    let writer = ReentryContext::current()?.packet_writer?;
    waiting_callbacks()
        .contains(&writer.callback)
        .then_some(writer.id)
}

/// The context a scope runs in, and whether an import already consumed its depth level.
#[derive(Clone, Copy)]
struct Scoped {
    context: ReentryContext,
    import: bool,
}

tokio::task_local! {
    /// `None` marks work that must not join the driver's active chain.
    static REENTRY_CONTEXT: Option<Scoped>;
}

/// The guest calls one Store is running, and the chain each of its task groups belongs to.
pub struct ReentryState {
    next_scope_id: AtomicU64,
    active_contexts: Mutex<Vec<(u64, ReentryContext)>>,
    groups: Mutex<TaskGroups>,
    /// Imports holding this Store's driver thread, see [`BlockedStore`].
    blocked: AtomicUsize,
}

#[derive(Default)]
struct TaskGroups {
    /// The group whose thread Wasmtime is running, so the import it polls is that group's.
    entered: Option<TaskGroupId>,
    contexts: HashMap<TaskGroupId, ReentryContext>,
}

impl ReentryState {
    pub fn new() -> Self {
        Self {
            next_scope_id: AtomicU64::new(0),
            active_contexts: Mutex::new(Vec::new()),
            groups: Mutex::new(TaskGroups::default()),
            blocked: AtomicUsize::new(0),
        }
    }

    /// Tracks which task group Wasmtime runs, so imports find the guest call that made them.
    pub fn task_group_hook(self: &Arc<Self>) -> impl TaskGroupHook {
        GroupHook(Arc::clone(self))
    }

    /// Binds the task group of a host-to-guest call, and every subtask it starts, to `context`
    /// until Wasmtime disposes of the group.
    pub fn bind_group(&self, group: TaskGroupId, context: ReentryContext) {
        self.groups().contexts.insert(group, context);
    }

    fn entered_context(&self) -> Option<ReentryContext> {
        let groups = self.groups();
        groups.contexts.get(&groups.entered?).copied()
    }

    fn groups(&self) -> std::sync::MutexGuard<'_, TaskGroups> {
        self.groups.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn enter_active_context(
        self: &Arc<Self>,
        context: ReentryContext,
    ) -> ActiveContextRegistration {
        let id = self.next_scope_id.fetch_add(1, Ordering::Relaxed);
        self.active_contexts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((id, context));
        ActiveContextRegistration {
            state: Arc::clone(self),
            id,
        }
    }

    pub fn has_active_context(&self, context: ReentryContext) -> bool {
        self.active_contexts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|(_, active)| {
                active.admission_id == context.admission_id && active.chain_id == context.chain_id
            })
    }

    /// Whether a guest call from the current chain could never start, as an import of the
    /// chain holds this Store's driver until the call returns.
    pub fn waits_for_current_chain(&self) -> bool {
        self.blocked.load(Ordering::Acquire) > 0
            && ReentryContext::current().is_some_and(|context| self.has_active_context(context))
    }

    fn remove_active_context(&self, id: u64) {
        let mut contexts = self
            .active_contexts
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(index) = contexts
            .iter()
            .rposition(|(context_id, _)| *context_id == id)
        {
            contexts.remove(index);
        }
    }
}

struct GroupHook(Arc<ReentryState>);

impl TaskGroupHook for GroupHook {
    fn handle_start(&mut self, _: TaskGroupId) -> wasmtime::Result<()> {
        Ok(())
    }

    fn handle_enter(&mut self, id: TaskGroupId) -> wasmtime::Result<()> {
        self.0.groups().entered = Some(id);
        Ok(())
    }

    fn handle_exit(&mut self, id: TaskGroupId) -> wasmtime::Result<()> {
        let mut groups = self.0.groups();
        if groups.entered == Some(id) {
            groups.entered = None;
        }
        Ok(())
    }

    /// Wasmtime reuses the id afterwards, so its binding must not outlive the group.
    fn handle_finish(&mut self, id: TaskGroupId) -> wasmtime::Result<()> {
        let mut groups = self.0.groups();
        groups.contexts.remove(&id);
        if groups.entered == Some(id) {
            groups.entered = None;
        }
        Ok(())
    }
}

pub struct ActiveContextRegistration {
    state: Arc<ReentryState>,
    id: u64,
}

impl Drop for ActiveContextRegistration {
    fn drop(&mut self) {
        self.state.remove_active_context(self.id);
    }
}

thread_local! {
    /// The Store whose driver this thread is polling.
    static DRIVER_REENTRY: RefCell<Option<Arc<ReentryState>>> = const { RefCell::new(None) };
}

/// Swaps its slot with `DRIVER_REENTRY` on creation and again on drop, so a poll costs no
/// reference count changes and nested drivers restore the outer one.
struct DriverReentryGuard<'a>(&'a mut Option<Arc<ReentryState>>);

impl<'a> DriverReentryGuard<'a> {
    fn enter(slot: &'a mut Option<Arc<ReentryState>>) -> Self {
        DRIVER_REENTRY.with_borrow_mut(|current| mem::swap(current, slot));
        Self(slot)
    }
}

impl Drop for DriverReentryGuard<'_> {
    fn drop(&mut self) {
        DRIVER_REENTRY.with_borrow_mut(|current| mem::swap(current, self.0));
    }
}

/// Marks a Store as unable to run guest calls until dropped, as one of its imports blocks the
/// driver's thread on them.
pub struct BlockedStore(Arc<ReentryState>);

impl BlockedStore {
    /// Call from a thread that blocks. `None` when it drives no Store.
    #[must_use]
    pub fn current() -> Option<Self> {
        let state = DRIVER_REENTRY.with_borrow(Clone::clone)?;
        state.blocked.fetch_add(1, Ordering::AcqRel);
        Some(Self(state))
    }
}

impl Drop for BlockedStore {
    fn drop(&mut self) {
        self.0.blocked.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Polls a Store driver so that synchronous host imports it runs see its active chain.
pub async fn driver_scope<F: Future>(reentry: Arc<ReentryState>, future: F) -> F::Output {
    let mut future = pin!(future);
    let mut slot = Some(reentry);
    poll_fn(|cx| {
        let _driver = DriverReentryGuard::enter(&mut slot);
        future.as_mut().poll(cx)
    })
    .await
}

/// Runs a guest call in `context`.
pub async fn scope<T>(context: ReentryContext, future: impl Future<Output = T>) -> T {
    let scoped = Scoped {
        context,
        import: false,
    };
    REENTRY_CONTEXT.scope(Some(scoped), future).await
}

/// Runs host work an import started, in the context [`ReentryContext::for_import`] gave it.
pub async fn import_scope<T>(context: ReentryContext, future: impl Future<Output = T>) -> T {
    let scoped = Scoped {
        context,
        import: true,
    };
    REENTRY_CONTEXT.scope(Some(scoped), future).await
}

/// Runs work a thread handed to the driver in that thread's import context, or in no chain
/// if it had none.
pub async fn submitter_scope<T>(
    context: Option<ReentryContext>,
    future: impl Future<Output = T>,
) -> T {
    let scoped = context.map(|context| Scoped {
        context,
        import: true,
    });
    REENTRY_CONTEXT.scope(scoped, future).await
}

/// Runs a guest call in `context`.
pub fn sync_scope<T>(context: ReentryContext, operation: impl FnOnce() -> T) -> T {
    let scoped = Scoped {
        context,
        import: false,
    };
    REENTRY_CONTEXT.sync_scope(Some(scoped), operation)
}

/// Runs synchronous host work an import started, like [`import_scope`].
pub fn import_sync_scope<T>(context: ReentryContext, operation: impl FnOnce() -> T) -> T {
    let scoped = Scoped {
        context,
        import: true,
    };
    REENTRY_CONTEXT.sync_scope(Some(scoped), operation)
}
