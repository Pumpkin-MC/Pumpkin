use std::{
    cell::RefCell,
    future::{Future, poll_fn},
    mem,
    pin::pin,
    sync::{
        Arc, Mutex, PoisonError, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub const MAX_SYNC_REENTRY_DEPTH: usize = 64;

static NEXT_ROOT_ADMISSION_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug)]
pub struct RootAdmission {
    state: Arc<RootAdmissionState>,
}

#[derive(Debug)]
struct RootAdmissionState {
    id: u64,
    next_chain_id: AtomicU64,
    /// The chain holding the permit. Empty once its last lease is gone, so a copied
    /// context of a finished chain is not admitted.
    holder: Mutex<Weak<ChainHold>>,
    gate: Arc<Semaphore>,
}

/// One root's admission. The permit is released when the last lease drops.
struct ChainHold {
    context: ReentryContext,
    acquired_at: Instant,
    _permit: OwnedSemaphorePermit,
}

/// A lease on a root's admission. The root and every piece of accepted work that
/// carries its chain hold one, so that work can finish its descendant calls even
/// after the root returned, while independent roots keep waiting.
#[derive(Clone)]
pub struct RootAdmissionGuard(Arc<ChainHold>);

impl RootAdmission {
    pub fn new() -> Self {
        Self {
            state: Arc::new(RootAdmissionState {
                id: NEXT_ROOT_ADMISSION_ID.fetch_add(1, Ordering::Relaxed),
                next_chain_id: AtomicU64::new(1),
                holder: Mutex::new(Weak::new()),
                gate: Arc::new(Semaphore::new(1)),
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
        (hold.context.chain_id == context.chain_id).then_some(RootAdmissionGuard(hold))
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
            _permit: permit,
        });
        *self
            .state
            .holder
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(&hold);
        Ok(RootAdmissionGuard(hold))
    }
}

impl RootAdmissionGuard {
    pub fn context(&self) -> ReentryContext {
        self.0.context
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
    pub packet_writer: Option<u64>,
}

impl ReentryContext {
    /// The context of the running guest call. Synchronous host imports are polled by the Store
    /// driver outside the call's task-local scope, so there it is a child of the driver's active
    /// chain, possibly beyond the depth limit (see [`Self::within_depth_limit`]).
    pub fn current() -> Option<Self> {
        REENTRY_CONTEXT
            .try_with(|context| *context)
            .unwrap_or_else(|_| {
                let context =
                    DRIVER_REENTRY.with_borrow(|reentry| reentry.as_ref()?.current_context())?;
                Some(Self {
                    depth: context.depth + 1,
                    ..context
                })
            })
    }

    /// The context for host work started on behalf of the current guest call: one level
    /// deeper, so every import into another guest consumes a depth level.
    pub fn for_import() -> wasmtime::Result<Option<Self>> {
        REENTRY_CONTEXT
            .try_with(|context| *context)
            .unwrap_or_else(|_| {
                DRIVER_REENTRY.with_borrow(|reentry| reentry.as_ref()?.current_context())
            })
            .map(Self::child)
            .transpose()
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

/// Returns the writer awaiting the active guest call, if it was invoked by a packet callback.
#[must_use]
pub fn current_packet_writer() -> Option<u64> {
    ReentryContext::current().and_then(|context| context.packet_writer)
}

tokio::task_local! {
    /// `None` marks work that must not join the driver's active chain.
    static REENTRY_CONTEXT: Option<ReentryContext>;
}

/// The guest calls one Store is running, innermost last.
pub struct ReentryState {
    next_scope_id: AtomicU64,
    active_contexts: Mutex<Vec<(u64, ReentryContext)>>,
}

impl ReentryState {
    pub const fn new() -> Self {
        Self {
            next_scope_id: AtomicU64::new(0),
            active_contexts: Mutex::new(Vec::new()),
        }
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

    pub fn current_context(&self) -> Option<ReentryContext> {
        self.active_contexts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .last()
            .map(|(_, context)| *context)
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

pub async fn scope<T>(context: ReentryContext, future: impl Future<Output = T>) -> T {
    REENTRY_CONTEXT.scope(Some(context), future).await
}

/// Runs work a thread handed to the driver in that thread's chain, or in none if it had none.
pub async fn submitter_scope<T>(
    context: Option<ReentryContext>,
    future: impl Future<Output = T>,
) -> T {
    REENTRY_CONTEXT.scope(context, future).await
}

pub fn sync_scope<T>(context: ReentryContext, operation: impl FnOnce() -> T) -> T {
    REENTRY_CONTEXT.sync_scope(Some(context), operation)
}
