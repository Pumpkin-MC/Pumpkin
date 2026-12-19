use std::{
    any::Any,
    collections::VecDeque,
    future::{Future, poll_fn},
    ops::Deref,
    panic::{AssertUnwindSafe, catch_unwind},
    pin::Pin,
    sync::{
        Arc, Condvar, Mutex as StdMutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use crate::origin::INVOCATION_ID;
use futures::{StreamExt, stream::FuturesUnordered};
use pumpkin_scheduler::{RegionContext, RegionInvocationGuard};
use tokio::sync::{Mutex, mpsc, oneshot};
use wasmtime::{
    Store,
    component::{Accessor, ComponentNamedList, Func, Lift, Lower, TypedFunc},
};

use crate::{
    RuntimeSpawner,
    chain::{
        ReentryContext, ReentryState, RootAdmissionGuard, WriterCallback, driver_scope,
        import_scope, import_sync_scope, scope, submitter_scope, sync_scope,
    },
    lifecycle::{DriverError, DriverJoin, DriverState, Lifecycle},
    policy::{ReentryPolicy, StorePolicy},
};

const STORE_QUEUE_CAPACITY: usize = 64;
const NATIVE_EXPORT_IDLE_TIMEOUT: Duration = Duration::from_secs(10);

type NativeExportJob = Box<dyn FnOnce() + Send + 'static>;

#[derive(Default)]
struct NativeExportPoolState {
    queue: VecDeque<NativeExportJob>,
    idle: usize,
}

/// Dedicated on-demand thread pool for concurrent native WIT exports.
///
/// Keeping native exports off Tokio's bounded blocking pool prevents starvation deadlocks when
/// exports block waiting on host imports that themselves dispatch onto Tokio's blocking pool
/// (`spawn_blocking`). Idle workers stay alive briefly to avoid per-call thread creation overhead.
struct NativeExportPool {
    state: StdMutex<NativeExportPoolState>,
    available: Condvar,
}

impl NativeExportPool {
    fn global() -> &'static Self {
        static POOL: OnceLock<NativeExportPool> = OnceLock::new();
        POOL.get_or_init(|| Self {
            state: StdMutex::new(NativeExportPoolState::default()),
            available: Condvar::new(),
        })
    }

    fn submit(&'static self, job: NativeExportJob) -> std::io::Result<()> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.idle > state.queue.len() {
            state.queue.push_back(job);
            self.available.notify_one();
            return Ok(());
        }
        drop(state);
        std::thread::Builder::new()
            .name("native-wit-export".to_owned())
            .spawn(move || {
                job();
                self.worker_loop();
            })?;
        Ok(())
    }

    fn worker_loop(&'static self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if let Some(job) = state.queue.pop_front() {
                drop(state);
                job();
                state = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                continue;
            }
            let deadline = Instant::now() + NATIVE_EXPORT_IDLE_TIMEOUT;
            state.idle += 1;
            let timed_out = loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break true;
                }
                let (next_state, wait_result) = self
                    .available
                    .wait_timeout(state, remaining)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state = next_state;
                if !state.queue.is_empty() {
                    break false;
                }
                if wait_result.timed_out() {
                    break true;
                }
            };
            state.idle -= 1;
            if let Some(job) = state.queue.pop_front() {
                drop(state);
                job();
                state = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            } else if timed_out {
                return;
            }
        }
    }
}

pub type StoreFuture<'a, R> = Pin<Box<dyn Future<Output = wasmtime::Result<R>> + Send + 'a>>;

trait StoreJob<T>: Send {
    fn run_concurrent(self: Box<Self>, accessor: &Accessor<T>) -> StoreFuture<'_, ()>;
}

trait GuestStoreJob<T>: Send {
    fn run_concurrent(self: Box<Self>, accessor: &Accessor<T>) -> StoreFuture<'_, ()>;
}

trait AccessorJob<T>: Send {
    fn run(self: Box<Self>, accessor: &Accessor<T>) -> StoreFuture<'_, ()>;
}

// TODO: merge with `BlockingAccessorCall`; only the reply channel differs.
struct AccessorCall<F, R> {
    call: F,
    result: oneshot::Sender<wasmtime::Result<R>>,
    context: Option<ReentryContext>,
    lease: Option<RootAdmissionGuard>,
    region: Option<RegionContext>,
}

impl<T, F, R> AccessorJob<T> for AccessorCall<F, R>
where
    T: Send + 'static,
    F: for<'a> FnOnce(&'a Accessor<T>) -> StoreFuture<'a, R> + Send + 'static,
    R: Send + 'static,
{
    fn run(self: Box<Self>, accessor: &Accessor<T>) -> StoreFuture<'_, ()> {
        let Self {
            call,
            result,
            context,
            lease,
            region,
        } = *self;
        Box::pin(RegionContext::scope_optional(
            region,
            submitter_scope(context, async move {
                let output = call(accessor).await;
                let _ = result.send(output);
                drop(lease);
                Ok(())
            }),
        ))
    }
}

struct BlockingAccessorCall<F, R> {
    call: F,
    result: std::sync::mpsc::SyncSender<wasmtime::Result<R>>,
    context: Option<ReentryContext>,
    lease: Option<RootAdmissionGuard>,
    region: Option<RegionContext>,
}

impl<T, F, R> AccessorJob<T> for BlockingAccessorCall<F, R>
where
    T: Send + 'static,
    F: for<'a> FnOnce(&'a Accessor<T>) -> StoreFuture<'a, R> + Send + 'static,
    R: Send + 'static,
{
    fn run(self: Box<Self>, accessor: &Accessor<T>) -> StoreFuture<'_, ()> {
        let Self {
            call,
            result,
            context,
            lease,
            region,
        } = *self;
        Box::pin(RegionContext::scope_optional(
            region,
            submitter_scope(context, async move {
                let output = call(accessor).await;
                let _ = result.send(output);
                drop(lease);
                Ok(())
            }),
        ))
    }
}

struct StoreCall<F, R> {
    call: F,
    result: oneshot::Sender<wasmtime::Result<R>>,
    region: Option<RegionContext>,
}

impl<T, F, R> StoreJob<T> for StoreCall<F, R>
where
    T: Send + 'static,
    F: FnOnce(&mut T) -> R + Send + 'static,
    R: Send + 'static,
{
    fn run_concurrent(self: Box<Self>, accessor: &Accessor<T>) -> StoreFuture<'_, ()> {
        let Self {
            call,
            result,
            region,
        } = *self;
        let output = RegionContext::with_optional(region, || {
            accessor.with(|mut access| call(access.data_mut()))
        });
        let _ = result.send(Ok(output));
        Box::pin(std::future::ready(Ok(())))
    }
}

struct ShutdownStoreCall<F, R> {
    call: F,
    result: oneshot::Sender<wasmtime::Result<R>>,
    policy: ReentryPolicy,
    inherited: Option<(ReentryContext, RootAdmissionGuard)>,
    reentry: Arc<ReentryState>,
}

impl<T, F, R> StoreJob<T> for ShutdownStoreCall<F, R>
where
    T: Send + 'static,
    F: for<'a> FnOnce(GuestScope<'a, T>) -> StoreFuture<'a, R> + Send + 'static,
    R: Send + 'static,
{
    fn run_concurrent(self: Box<Self>, accessor: &Accessor<T>) -> StoreFuture<'_, ()> {
        let Self {
            call,
            result,
            policy,
            inherited,
            reentry,
        } = *self;
        Box::pin(async move {
            // Draining callbacks can need the same permit. Take it only for the finalizer.
            let (context, admission) = match inherited {
                Some((context, lease)) if lease.is_current() => (context, lease),
                _ => {
                    let root = policy.acquire_root().await?;
                    (root.context(), root)
                }
            };
            let guest = GuestScope {
                accessor,
                guest_call_failure: Arc::new(GuestCallFailure::default()),
                admission: admission.clone(),
                context,
                reentry: Arc::clone(&reentry),
            };
            let output = scope(context, async move {
                let invocation = reentry.enter_active_context(context);
                INVOCATION_ID
                    .scope(invocation.id, async move { call(guest).await })
                    .await
            })
            .await;
            drop(admission);
            match output {
                Ok(value) => {
                    let _ = result.send(Ok(value));
                    Ok(())
                }
                Err(error) => {
                    let message = error.to_string();
                    let _ = result.send(Err(error));
                    Err(wasmtime::Error::msg(message))
                }
            }
        })
    }
}

struct GuestStoreCall<F, R> {
    call: F,
    result: oneshot::Sender<wasmtime::Result<R>>,
    context: ReentryContext,
    reentry: Arc<ReentryState>,
    guest_call_failure: Arc<GuestCallFailure>,
    /// The root's admission or a lease on it, held until the call finishes.
    root_admission: RootAdmissionGuard,
    region_guard: Option<RegionInvocationGuard>,
    region: Option<RegionContext>,
}

#[derive(Default)]
struct GuestCallFailure {
    message: OnceLock<String>,
}

impl GuestCallFailure {
    fn record(&self, error: &wasmtime::Error) {
        let _ = self.message.set(format!("{error:#}"));
    }

    fn message(&self) -> Option<String> {
        self.message.get().cloned()
    }
}

impl<F, R> GuestStoreCall<F, R>
where
    R: Send + 'static,
{
    async fn execute<T>(self, accessor: &Accessor<T>) -> wasmtime::Result<()>
    where
        T: Send + 'static,
        F: for<'scope> FnOnce(GuestScope<'scope, T>) -> StoreFuture<'scope, R> + Send + 'static,
    {
        let Self {
            call,
            result,
            context,
            reentry,
            guest_call_failure,
            root_admission,
            region_guard,
            region,
        } = self;
        // A detached chain can expire while this job is waiting in the Store queue.
        if !root_admission.is_current() {
            let _ = result.send(Err(wasmtime::Error::msg(
                "Wasm plugin call admission expired before execution",
            )));
            return Ok(());
        }
        let guest = GuestScope {
            accessor,
            guest_call_failure: Arc::clone(&guest_call_failure),
            admission: root_admission.clone(),
            context,
            reentry: Arc::clone(&reentry),
        };
        let output = RegionContext::scope_optional(
            region,
            scope(context, async move {
                let invocation = reentry.enter_active_context(context);
                INVOCATION_ID
                    .scope(invocation.id, async move { call(guest).await })
                    .await
            }),
        )
        .await;
        let guest_call_failure = guest_call_failure.message();
        drop(region_guard);
        drop(root_admission);
        if let Some(message) = guest_call_failure {
            let output = match output {
                Ok(_) => Err(wasmtime::Error::msg(message.clone())),
                Err(error) => Err(error),
            };
            let _ = result.send(output);
            Err(wasmtime::Error::msg(message))
        } else {
            let _ = result.send(output);
            Ok(())
        }
    }
}

impl<T, F, R> GuestStoreJob<T> for GuestStoreCall<F, R>
where
    T: Send + 'static,
    F: for<'a> FnOnce(GuestScope<'a, T>) -> StoreFuture<'a, R> + Send + 'static,
    R: Send + 'static,
{
    fn run_concurrent(self: Box<Self>, accessor: &Accessor<T>) -> StoreFuture<'_, ()> {
        Box::pin((*self).execute(accessor))
    }
}

/// Capability available while one synchronous legacy guest call is active.
///
/// Store data may only be borrowed by a synchronous closure. The underlying
/// Wasmtime Store context is never exposed outside this crate.
pub struct GuestScope<'a, T: 'static> {
    accessor: &'a Accessor<T>,
    guest_call_failure: Arc<GuestCallFailure>,
    admission: RootAdmissionGuard,
    /// The chain of this call, which every guest task it starts is bound to.
    context: ReentryContext,
    reentry: Arc<ReentryState>,
}

#[cfg(test)]
impl<'a, T> GuestScope<'a, T> {
    pub(crate) const fn accessor(&self) -> &'a Accessor<T> {
        self.accessor
    }
}

impl<T> GuestScope<'_, T>
where
    T: Send + 'static,
{
    pub fn with<R>(&mut self, call: impl for<'store> FnOnce(StoreDataMut<'store, T>) -> R) -> R {
        self.accessor.with(|mut access| {
            call(StoreDataMut {
                data: access.data_mut(),
            })
        })
    }

    pub async fn call<Params, Return>(
        &mut self,
        function: TypedFunc<Params, Return>,
        params: Params,
    ) -> wasmtime::Result<Return>
    where
        Params: ComponentNamedList + Lower + 'static,
        Return: ComponentNamedList + Lift + 'static,
    {
        if let Some(message) = self.guest_call_failure.message() {
            return Err(wasmtime::Error::msg(message));
        }
        let call = self
            .accessor
            .with(|access| function.start_call_concurrent(access, params));
        let result = match call {
            Ok(call) => {
                // Imports of this call and of the subtasks it leaves running resolve to its chain.
                self.reentry.bind_group(call.group(), self.context);
                function.finish_call_concurrent(self.accessor, call).await
            }
            Err(error) => Err(error),
        };
        if let Err(error) = &result {
            self.guest_call_failure.record(error);
        }
        result
    }

    /// Like [`Self::call`], for exports whose generated `TypedFunc` borrows its arguments and so
    /// cannot be moved into a `'static` job. Takes the untyped `Func` and re-types it here with
    /// owned arguments.
    pub async fn call_func<Params, Return>(
        &mut self,
        function: Func,
        params: Params,
    ) -> wasmtime::Result<Return>
    where
        Params: ComponentNamedList + Lower + 'static,
        Return: ComponentNamedList + Lift + 'static,
    {
        let function = self
            .accessor
            .with(|access| function.typed::<Params, Return>(access))?;
        self.call(function, params).await
    }

    /// Invokes a synchronous native WIT export on a concurrent store using a dedicated export
    /// worker pool so the concurrent `Accessor` loop and Tokio's blocking pool remain free to
    /// service host imports and reentrant guest callbacks.
    pub async fn call_native_concurrent<R>(
        &mut self,
        call: impl FnOnce() -> wasmtime::Result<R> + Send + 'static,
    ) -> wasmtime::Result<R>
    where
        R: Send + 'static,
    {
        if let Some(message) = self.guest_call_failure.message() {
            return Err(wasmtime::Error::msg(message));
        }
        let result = {
            let context = self.context;
            let region = RegionContext::current();
            let region_guard = region.as_ref().map(RegionContext::retain).transpose()?;
            // The export keeps running if this call is dropped, so it stays an active call of
            // this chain and keeps the admission until it returns.
            let active_context = self.reentry.enter_active_context(context);
            let lease = self.admission.clone();
            let (tx, rx) = oneshot::channel();
            let job: NativeExportJob = Box::new(move || {
                // A native export waits for imports on the Store thread. Each import
                // acquires the region while it runs, so the export only carries its identity.
                let outcome = catch_unwind(AssertUnwindSafe(move || {
                    RegionContext::with_optional(region, || sync_scope(context, call))
                }))
                .unwrap_or_else(|payload| {
                    Err(wasmtime::Error::msg(format!(
                        "Native WIT guest export panicked: {}",
                        panic_message(&*payload)
                    )))
                });
                drop(region_guard);
                drop(active_context);
                drop(lease);
                let _ = tx.send(outcome);
            });
            match NativeExportPool::global().submit(job) {
                Ok(()) => rx.await.map_err(|error| {
                    wasmtime::Error::msg(format!("Native WIT guest export failed: {error}"))
                })?,
                Err(error) => Err(wasmtime::Error::msg(format!(
                    "Failed to schedule native WIT guest export: {error}"
                ))),
            }
        };
        if let Err(error) = &result {
            self.guest_call_failure.record(error);
        }
        result
    }
}

pub struct StoreDataMut<'a, T> {
    data: &'a mut T,
}

impl<T> StoreDataMut<'_, T> {
    pub const fn data_mut(&mut self) -> &mut T {
        self.data
    }
}

enum StoreMessage<T> {
    Call(Box<dyn StoreJob<T>>),
    GuestCall(Box<dyn GuestStoreJob<T>>),
    Shutdown(Box<dyn StoreJob<T>>),
}

enum ControlMessage {
    Dropped,
    Discarded,
}

struct StoreShared<T, P> {
    sender: mpsc::Sender<StoreMessage<T>>,
    accessor_sender: mpsc::UnboundedSender<Box<dyn AccessorJob<T>>>,
    accepting: Arc<AtomicBool>,
    guest_call_failure: Arc<GuestCallFailure>,
    send_gate: Mutex<()>,
    lifecycle: Arc<Lifecycle>,
    reentry: Arc<ReentryState>,
    policy: P,
}

/// Cloneable submission and observation capability for one Wasmtime Store.
pub struct StoreHandle<T, P> {
    shared: Arc<StoreShared<T, P>>,
}

impl<T, P> Clone for StoreHandle<T, P> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl<T, P> StoreHandle<T, P>
where
    T: Send + 'static,
    P: StorePolicy,
{
    #[must_use]
    pub fn state(&self) -> DriverState {
        self.shared.lifecycle.state()
    }

    #[must_use]
    pub fn driver_join(&self) -> DriverJoin {
        self.shared.lifecycle.subscribe()
    }

    /// Queues a short synchronous operation on the Store data. Once accepted,
    /// the operation runs even if the caller stops waiting for its result.
    ///
    /// The closure cannot await, so it cannot delay other plugin work beyond its own runtime. Keep
    /// it brief; anything that needs the guest or an async host operation belongs in
    /// [`StoreHandle::call_guest`].
    pub async fn call<R, F>(&self, call: F) -> wasmtime::Result<R>
    where
        F: FnOnce(&mut T) -> R + Send + 'static,
        R: Send + 'static,
    {
        let (result, receiver) = oneshot::channel();
        let send_guard = self.shared.send_gate.lock().await;
        self.ensure_accepting("Wasm plugin store is shutting down")?;
        let permit = self
            .shared
            .sender
            .reserve()
            .await
            .map_err(|_| self.terminal_error("Wasm plugin store driver is not running"))?;
        permit.send(StoreMessage::Call(Box::new(StoreCall {
            call,
            result,
            region: RegionContext::current(),
        })));
        drop(send_guard);

        self.receive_result(receiver, "Wasm plugin store call did not complete")
            .await
    }

    /// Runs an async host operation directly on a concurrent Store's [`Accessor`] event loop.
    ///
    /// Uses a dedicated unbounded channel so native WIT host imports called from inside an active
    /// guest export or from a plugin background thread never deadlock behind queued guest calls or
    /// shutdown draining.
    pub async fn run_with_accessor<R, F>(&self, call: F) -> wasmtime::Result<R>
    where
        F: for<'a> FnOnce(&'a Accessor<T>) -> StoreFuture<'a, R> + Send + 'static,
        R: Send + 'static,
    {
        let (result, receiver) = oneshot::channel();
        let (context, lease) = self.submitter_chain()?;
        self.shared
            .accessor_sender
            .send(Box::new(AccessorCall {
                call,
                result,
                context,
                lease,
                region: self.shared.reentry.active_region(),
            }))
            .map_err(|_| self.terminal_error("Wasm plugin store driver is not running"))?;
        self.receive_result(receiver, "Wasm plugin accessor operation did not complete")
            .await
    }

    /// Synchronous counterpart to [`Self::run_with_accessor`] safe to call from any thread
    /// (including Tokio blocking threads, foreign Tokio runtimes, Rayon workers, and JVM threads)
    /// without calling `Handle::block_on`.
    pub fn run_with_accessor_blocking<R, F>(&self, call: F) -> wasmtime::Result<R>
    where
        F: for<'a> FnOnce(&'a Accessor<T>) -> StoreFuture<'a, R> + Send + 'static,
        R: Send + 'static,
    {
        let (result, receiver) = std::sync::mpsc::sync_channel(1);
        let (context, lease) = self.submitter_chain()?;
        self.shared
            .accessor_sender
            .send(Box::new(BlockingAccessorCall {
                call,
                result,
                context,
                lease,
                region: self.shared.reentry.active_region(),
            }))
            .map_err(|_| self.terminal_error("Wasm plugin store driver is not running"))?;
        receiver.recv().unwrap_or_else(|_| {
            Err(self.terminal_error("Wasm plugin accessor operation did not complete"))
        })
    }

    /// The submitting thread's chain one level deeper, leased while it is live so the job can
    /// finish its descendant calls even if the submitter stops waiting.
    ///
    /// # Errors
    ///
    /// Returns an error if the submitter is at the reentry depth limit.
    fn submitter_chain(
        &self,
    ) -> wasmtime::Result<(Option<ReentryContext>, Option<RootAdmissionGuard>)> {
        let context = ReentryContext::for_import()?;
        let lease = context.and_then(|context| self.shared.policy.lease(context));
        Ok((context, lease))
    }

    fn ensure_accepting(&self, message: &'static str) -> wasmtime::Result<()> {
        match self.state() {
            DriverState::Failed(error) => Err(wasmtime::Error::msg(format!(
                "Wasm plugin store driver failed: {error}"
            ))),
            DriverState::Stopped => Err(wasmtime::Error::msg(message)),
            _ if self.shared.guest_call_failure.message().is_some() => Err(wasmtime::Error::msg(
                "Wasm plugin store failed during a guest call",
            )),
            _ if self.shared.accepting.load(Ordering::Acquire) => Ok(()),
            _ => Err(wasmtime::Error::msg(message)),
        }
    }

    fn terminal_error(&self, fallback: &'static str) -> wasmtime::Error {
        match self.state() {
            DriverState::Failed(error) => {
                wasmtime::Error::msg(format!("Wasm plugin store driver failed: {error}"))
            }
            DriverState::Stopped => wasmtime::Error::msg("Wasm plugin store driver has stopped"),
            _ => wasmtime::Error::msg(fallback),
        }
    }

    async fn receive_result<R>(
        &self,
        receiver: oneshot::Receiver<wasmtime::Result<R>>,
        fallback: &'static str,
    ) -> wasmtime::Result<R> {
        if let Ok(result) = receiver.await {
            result
        } else {
            let mut join = self.driver_join();
            match join.wait().await {
                Ok(()) => Err(wasmtime::Error::msg(fallback)),
                Err(error) => Err(wasmtime::Error::msg(format!(
                    "Wasm plugin store driver failed: {error}"
                ))),
            }
        }
    }
}

impl<T> StoreHandle<T, ReentryPolicy>
where
    T: Send + 'static,
{
    /// Queues a synchronous guest call, or routes it through the active host
    /// frame when this Store already appears in the current causal chain.
    pub async fn call_guest<R, F>(&self, call: F) -> wasmtime::Result<R>
    where
        F: for<'a> FnOnce(GuestScope<'a, T>) -> StoreFuture<'a, R> + Send + 'static,
        R: Send + 'static,
    {
        self.call_guest_from_packet_writer(None, call).await
    }

    /// Queues a guest call and carries the writer identity to any reentrant host imports.
    pub async fn call_guest_from_packet_writer<R, F>(
        &self,
        packet_writer: Option<u64>,
        call: F,
    ) -> wasmtime::Result<R>
    where
        F: for<'a> FnOnce(GuestScope<'a, T>) -> StoreFuture<'a, R> + Send + 'static,
        R: Send + 'static,
    {
        if let Some(message) = self.shared.guest_call_failure.message() {
            return Err(wasmtime::Error::msg(format!(
                "Wasm plugin store failed during a guest call: {message}"
            )));
        }
        // The writer waits only as long as this call is awaited, not as long as its guest tasks.
        let writer_callback = packet_writer.map(WriterCallback::wait);
        let region = RegionContext::current();
        let (result, receiver) = oneshot::channel();
        let inherited_context = self.shared.policy.inherited_context()?;
        let (context, root_admission) = if let Some((context, lease)) = inherited_context {
            tracing::trace!(
                "Inherited plugin call chain {} at depth {}",
                context.chain_id,
                context.depth
            );
            (context, lease)
        } else {
            self.ensure_accepting("Wasm plugin store is shutting down")?;
            let admission = self.shared.policy.acquire_root().await?;
            (admission.context(), admission)
        };
        let job: Box<dyn GuestStoreJob<T>> = Box::new(GuestStoreCall {
            call,
            result,
            context: ReentryContext {
                packet_writer: writer_callback
                    .as_ref()
                    .map(WriterCallback::writer)
                    .or(context.packet_writer),
                ..context
            },
            reentry: Arc::clone(&self.shared.reentry),
            guest_call_failure: Arc::clone(&self.shared.guest_call_failure),
            root_admission,
            // The Store finishes accepted calls even if the caller drops its future.
            region_guard: region.as_ref().map(RegionContext::retain).transpose()?,
            region,
        });

        let send_guard = self.shared.send_gate.lock().await;
        self.ensure_accepting("Wasm plugin store is shutting down")?;
        let permit = self
            .shared
            .sender
            .reserve()
            .await
            .map_err(|_| self.terminal_error("Wasm plugin store driver is not running"))?;
        permit.send(StoreMessage::GuestCall(job));
        drop(send_guard);

        self.receive_result(receiver, "Wasm plugin guest call did not complete")
            .await
    }
    /// Returns the region of the guest invocation being polled on this thread.
    #[must_use]
    pub fn active_region_context(&self) -> Option<RegionContext> {
        self.shared.reentry.active_region()
    }

    /// Awaits host work in the importing guest call's chain with the reentry depth incremented,
    /// unless the import already did so on its way here (e.g. through an accessor job)
    ///
    /// Host imports are polled by Wasmtime's own event loop, outside the guest call's task-local
    /// scope, so the context comes from the guest call whose task group made the import
    /// Without one, the future runs without adding a reentry context
    ///
    /// # Errors
    ///
    /// Returns an error before polling the future if the reentry depth limit is reached
    pub async fn in_active_context<R>(
        &self,
        future: impl Future<Output = R>,
    ) -> wasmtime::Result<R> {
        let context = ReentryContext::for_import()?;
        Ok(
            RegionContext::scope_optional(self.active_region_context(), async move {
                match context {
                    Some(context) => import_scope(context, future).await,
                    None => future.await,
                }
            })
            .await,
        )
    }

    /// Runs synchronous host work on Tokio's blocking pool in the importing guest call's chain
    ///
    /// Increments the reentry depth before spawning so callbacks inherit the same chain and
    /// root admission on the blocking thread. The operation holds a lease on that admission, so
    /// its callbacks can still join the chain if the import is cancelled while it runs, until
    /// the chain's grace of five seconds after its root ended runs out
    /// Without an active guest call, the operation runs without adding a reentry context
    ///
    /// # Errors
    ///
    /// Returns an error if the reentry depth limit is reached or the blocking task fails
    /// The operation is not spawned when the depth check fails
    pub async fn spawn_blocking_in_active_context<R, F>(&self, operation: F) -> wasmtime::Result<R>
    where
        R: Send + 'static,
        F: FnOnce() -> R + Send + 'static,
    {
        // The closure keeps running if the import is cancelled, so it keeps the admission too.
        let (context, lease) = self.submitter_chain()?;
        let region = self.active_region_context();
        let ownership = region.as_ref().map(RegionContext::retain).transpose()?;
        tokio::task::spawn_blocking(move || {
            let _ownership = ownership;
            let operation = || match context {
                Some(context) => import_sync_scope(context, operation),
                None => operation(),
            };
            let output = match region {
                Some(region) => region.execute(operation),
                None => RegionContext::with_optional(None, operation),
            };
            drop(lease);
            output
        })
        .await
        .map_err(|error| {
            wasmtime::Error::msg(format!(
                "Synchronous Wasm plugin host operation failed: {error}"
            ))
        })
    }
}

/// Non-cloneable owner of one Store driver's lifecycle capability.
pub struct StoreExecutor<T: 'static, P>
where
    P: StorePolicy,
{
    handle: StoreHandle<T, P>,
    control: mpsc::UnboundedSender<ControlMessage>,
    terminal_admitted: AtomicBool,
}

impl<T, P> StoreExecutor<T, P>
where
    T: Send + 'static,
    P: StorePolicy,
{
    pub async fn start(
        mut store: Store<T>,
        policy: P,
        spawner: Arc<dyn RuntimeSpawner>,
    ) -> wasmtime::Result<Self> {
        let (sender, receiver) = mpsc::channel(STORE_QUEUE_CAPACITY);
        let (accessor_sender, accessor_receiver) = mpsc::unbounded_channel();
        let (control, control_receiver) = mpsc::unbounded_channel();
        let lifecycle = Lifecycle::new();
        let accepting = Arc::new(AtomicBool::new(true));
        let guest_call_failure = Arc::new(GuestCallFailure::default());
        let shared = Arc::new(StoreShared {
            sender,
            accessor_sender,
            accepting: Arc::clone(&accepting),
            guest_call_failure,
            send_gate: Mutex::new(()),
            lifecycle: Arc::clone(&lifecycle),
            reentry: Arc::new(ReentryState::new()),
            policy,
        });
        let (ready_sender, ready) = oneshot::channel();
        let policy_name = P::NAME;
        let reentry = Arc::clone(&shared.reentry);
        store.task_group_hook(reentry.task_group_hook());
        let task_guard = DriverTaskGuard::new(Arc::clone(&lifecycle), accepting);

        tracing::debug!(
            wasm_plugin_policy = policy_name,
            "Starting Wasm plugin store driver"
        );

        spawner
            .spawn(Box::pin(driver_scope(reentry, async move {
                let mut task_guard = task_guard;
                run_concurrent_driver(
                    store,
                    receiver,
                    accessor_receiver,
                    control_receiver,
                    Arc::clone(&task_guard.lifecycle),
                    ready_sender,
                    policy_name,
                )
                .await;
                task_guard.disarm();
            })))
            .map_err(|error| {
                let error = Arc::new(DriverError::new(format!(
                    "Failed to spawn Wasm plugin store driver: {error}"
                )));
                lifecycle.transition(DriverState::Failed(Arc::clone(&error)));
                wasmtime::Error::msg(error.to_string())
            })?;

        if ready.await.is_err() {
            let mut join = lifecycle.subscribe();
            return match join.wait().await {
                Ok(()) => Err(wasmtime::Error::msg(
                    "Wasm plugin store driver stopped before becoming ready",
                )),
                Err(error) => Err(wasmtime::Error::msg(format!(
                    "Wasm plugin store driver failed before becoming ready: {error}"
                ))),
            };
        }

        Ok(Self {
            handle: StoreHandle { shared },
            control,
            terminal_admitted: AtomicBool::new(false),
        })
    }

    #[must_use]
    pub fn handle(&self) -> StoreHandle<T, P> {
        self.handle.clone()
    }

    #[must_use]
    pub fn driver_join(&self) -> DriverJoin {
        self.handle.driver_join()
    }

    fn claim_terminal(&self) -> bool {
        self.terminal_admitted
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Stops admission and drains accepted work without running a final Store
    /// operation.
    ///
    /// This is intended for a Store whose owner was prepared but never admitted
    /// to its higher-level lifecycle. Dropping an executor without either
    /// calling this method or completing [`Self::shutdown`] remains an error.
    pub fn discard(&self) {
        if !self.claim_terminal() {
            return;
        }

        self.handle.shared.accepting.store(false, Ordering::Release);

        let _ = self.control.send(ControlMessage::Discarded);
    }
}

impl<T> StoreExecutor<T, ReentryPolicy>
where
    T: Send + 'static,
{
    /// Stops admission, drains accepted work, runs one final Store operation,
    /// drains Wasmtime tasks, and drops the Store.
    pub async fn shutdown<R, F>(&self, call: F) -> wasmtime::Result<R>
    where
        F: for<'a> FnOnce(GuestScope<'a, T>) -> StoreFuture<'a, R> + Send + 'static,
        R: Send + 'static,
    {
        let (result, receiver) = oneshot::channel();
        self.handle
            .ensure_accepting("Wasm plugin store is already shutting down")?;
        // An expired chain can still be running on the Store shutdown would drain.
        if let Some(context) = ReentryContext::current()
            && self.handle.shared.reentry.has_active_context(context)
        {
            return Err(wasmtime::Error::msg(
                "Cannot shut down a Wasm plugin store while it is active in the current causal chain",
            ));
        }
        let inherited_context = self.handle.shared.policy.inherited_context()?;
        let send_guard = self.handle.shared.send_gate.lock().await;
        self.handle
            .ensure_accepting("Wasm plugin store is already shutting down")?;
        let permit = self.handle.shared.sender.reserve().await.map_err(|_| {
            self.handle
                .terminal_error("Wasm plugin store driver is not running")
        })?;

        if !self.claim_terminal() {
            drop(permit);
            return Err(wasmtime::Error::msg(
                "Already shutting down wasm plugin store",
            ));
        }

        self.handle.shared.accepting.store(false, Ordering::Release);

        permit.send(StoreMessage::Shutdown(Box::new(ShutdownStoreCall {
            call,
            result,
            policy: self.handle.shared.policy.clone(),
            inherited: inherited_context,
            reentry: Arc::clone(&self.handle.shared.reentry),
        })));
        drop(send_guard);

        let result = receiver.await;
        let mut join = self.driver_join();
        let terminal = join.wait().await;
        reconcile_shutdown_result(result, terminal)
    }
}

pub fn reconcile_shutdown_result<R>(
    result: Result<wasmtime::Result<R>, oneshot::error::RecvError>,
    terminal: Result<(), Arc<DriverError>>,
) -> wasmtime::Result<R> {
    match (result, terminal) {
        (Ok(Err(error)), _) => Err(error),
        (Ok(Ok(value)), Ok(())) => Ok(value),
        (Ok(Ok(_)) | Err(_), Err(error)) => Err(wasmtime::Error::msg(format!(
            "Wasm plugin store driver failed: {error}"
        ))),
        (Err(_), Ok(())) => Err(wasmtime::Error::msg(
            "Wasm plugin store shutdown did not complete",
        )),
    }
}

impl<T, P> Deref for StoreExecutor<T, P>
where
    P: StorePolicy,
{
    type Target = StoreHandle<T, P>;

    fn deref(&self) -> &Self::Target {
        &self.handle
    }
}

impl<T, P> Drop for StoreExecutor<T, P>
where
    P: StorePolicy,
{
    fn drop(&mut self) {
        if self.terminal_admitted.load(Ordering::Acquire)
            || !self.handle.shared.accepting.swap(false, Ordering::AcqRel)
        {
            return;
        }

        let _ = self.control.send(ControlMessage::Dropped);
    }
}

pub type PluginStore<T> = StoreExecutor<T, ReentryPolicy>;

fn control_result(message: Option<&ControlMessage>) -> wasmtime::Result<()> {
    match message {
        Some(ControlMessage::Dropped) => Err(wasmtime::Error::msg(
            "Wasm plugin store lifecycle control was dropped before shutdown",
        )),
        Some(ControlMessage::Discarded) => Ok(()),
        None => Err(wasmtime::Error::msg(
            "Wasm plugin store submission channel closed before shutdown",
        )),
    }
}

// TODO: one `spawn_accessor_job` helper for the four identical accessor job spawns here and
// in `run_shutdown_with_accessor` and `run_concurrent_driver`.
async fn drain_active_calls_with_accessor<T: Send + 'static>(
    accessor: &Accessor<T>,
    active_calls: &mut FuturesUnordered<wasmtime::component::JoinHandle>,
    accessor_receiver: &mut mpsc::UnboundedReceiver<Box<dyn AccessorJob<T>>>,
) -> wasmtime::Result<()> {
    while !active_calls.is_empty() {
        tokio::select! {
            biased;
            Some(()) = active_calls.next() => {}
            Some(accessor_job) = accessor_receiver.recv() => {
                active_calls.push(
                    accessor.spawn(async move |accessor| accessor_job.run(accessor).await)?,
                );
            }
        }
    }
    Ok(())
}

async fn run_shutdown_with_accessor<T: Send + 'static>(
    accessor: &Accessor<T>,
    active_calls: &mut FuturesUnordered<wasmtime::component::JoinHandle>,
    accessor_receiver: &mut mpsc::UnboundedReceiver<Box<dyn AccessorJob<T>>>,
    job: Box<dyn StoreJob<T>>,
) -> wasmtime::Result<()> {
    let shutdown_fut = job.run_concurrent(accessor);
    tokio::pin!(shutdown_fut);
    let result = loop {
        tokio::select! {
            res = &mut shutdown_fut => break res,
            Some(()) = active_calls.next(), if !active_calls.is_empty() => {}
            Some(accessor_job) = accessor_receiver.recv() => {
                active_calls.push(
                    accessor.spawn(async move |accessor| accessor_job.run(accessor).await)?,
                );
            }
        }
    };
    drain_active_calls_with_accessor(accessor, active_calls, accessor_receiver).await?;
    result
}

// TODO: the `StoreMessage` match exists twice (accepting and draining); move it into one helper
// and drop the `too_many_lines` allow.
#[allow(clippy::too_many_lines)]
async fn run_concurrent_driver<T>(
    mut store: Store<T>,
    mut receiver: mpsc::Receiver<StoreMessage<T>>,
    mut accessor_receiver: mpsc::UnboundedReceiver<Box<dyn AccessorJob<T>>>,
    mut control: mpsc::UnboundedReceiver<ControlMessage>,
    lifecycle: Arc<Lifecycle>,
    ready: oneshot::Sender<()>,
    policy_name: &'static str,
) where
    T: Send + 'static,
{
    let loop_lifecycle = Arc::clone(&lifecycle);
    let result = store
        .run_concurrent(async move |accessor| -> wasmtime::Result<()> {
            loop_lifecycle.transition(DriverState::Accepting);
            let _ = ready.send(());
            let mut active_calls = FuturesUnordered::new();

            loop {
                let message = tokio::select! {
                    Some(()) = active_calls.next(), if !active_calls.is_empty() => {
                        continue;
                    }
                    Some(control_message) = control.recv() => {
                        loop_lifecycle.transition(DriverState::Draining);
                        receiver.close();
                        loop {
                            let message = tokio::select! {
                                Some(()) = active_calls.next(), if !active_calls.is_empty() => {
                                    continue;
                                }
                                Some(accessor_job) = accessor_receiver.recv() => {
                                    active_calls.push(
                                        accessor.spawn(async move |accessor| accessor_job.run(accessor).await)?,
                                    );
                                    continue;
                                }
                                message = receiver.recv() => message,
                            };
                            let Some(message) = message else {
                                break;
                            };
                            match message {
                                StoreMessage::Call(job) => {
                                    job.run_concurrent(accessor).await?;
                                }
                                StoreMessage::GuestCall(job) => {
                                    active_calls.push(accessor.spawn(async move |accessor| job.run_concurrent(accessor).await)?);
                                }
                                StoreMessage::Shutdown(job) => {
                                    drain_active_calls_with_accessor(accessor, &mut active_calls, &mut accessor_receiver).await?;
                                    loop_lifecycle.transition(DriverState::Stopping);
                                    let result = run_shutdown_with_accessor(accessor, &mut active_calls, &mut accessor_receiver, job).await;
                                    poll_fn(|cx| accessor.poll_no_interesting_tasks(cx)).await;
                                    return result;
                                }
                            }
                        }
                        drain_active_calls_with_accessor(accessor, &mut active_calls, &mut accessor_receiver).await?;
                        loop_lifecycle.transition(DriverState::Stopping);
                        poll_fn(|cx| accessor.poll_no_interesting_tasks(cx)).await;
                        return control_result(Some(&control_message));
                    }
                    Some(accessor_job) = accessor_receiver.recv() => {
                        active_calls.push(
                            accessor.spawn(async move |accessor| accessor_job.run(accessor).await)?,
                        );
                        continue;
                    }
                    message = receiver.recv() => message,
                };
                let Some(message) = message else {
                    loop_lifecycle.transition(DriverState::Draining);
                    drain_active_calls_with_accessor(accessor, &mut active_calls, &mut accessor_receiver).await?;
                    // The owner may have closed the submission channel while its control signal is still pending
                    let control_message = control.recv().await;
                    loop_lifecycle.transition(DriverState::Stopping);
                    poll_fn(|cx| accessor.poll_no_interesting_tasks(cx)).await;
                    return control_result(control_message.as_ref());
                };

                match message {
                    StoreMessage::Call(job) => {
                        job.run_concurrent(accessor).await?;
                    }
                    StoreMessage::GuestCall(job) => {
                        active_calls.push(accessor.spawn(async move |accessor| job.run_concurrent(accessor).await)?);
                    }
                    StoreMessage::Shutdown(job) => {
                        loop_lifecycle.transition(DriverState::Draining);
                        receiver.close();
                        drain_active_calls_with_accessor(accessor, &mut active_calls, &mut accessor_receiver).await?;
                        loop_lifecycle.transition(DriverState::Stopping);
                        let result = run_shutdown_with_accessor(accessor, &mut active_calls, &mut accessor_receiver, job).await;
                        poll_fn(|cx| accessor.poll_no_interesting_tasks(cx)).await;
                        return result;
                    }
                }
            }
        })
        .await;
    drop(store);

    match result {
        Ok(Ok(())) => lifecycle.transition(DriverState::Stopped),
        Ok(Err(error)) | Err(error) => {
            let error = Arc::new(DriverError::new(error.to_string()));
            tracing::error!(
                %error,
                wasm_plugin_policy = policy_name,
                "Wasm plugin store driver stopped"
            );
            lifecycle.transition(DriverState::Failed(error));
        }
    }
}

struct DriverTaskGuard {
    lifecycle: Arc<Lifecycle>,
    accepting: Arc<AtomicBool>,
    armed: bool,
}

impl DriverTaskGuard {
    const fn new(lifecycle: Arc<Lifecycle>, accepting: Arc<AtomicBool>) -> Self {
        Self {
            lifecycle,
            accepting,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.accepting.store(false, Ordering::Release);
        self.armed = false;
    }
}

impl Drop for DriverTaskGuard {
    fn drop(&mut self) {
        if self.armed {
            self.accepting.store(false, Ordering::Release);
            self.lifecycle
                .transition(DriverState::Failed(Arc::new(DriverError::new(
                    "Wasm plugin store driver task ended without reporting a terminal state",
                ))));
        }
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    payload.downcast_ref::<&str>().map_or_else(
        || {
            payload
                .downcast_ref::<String>()
                .cloned()
                .unwrap_or_else(|| "unknown panic payload".to_owned())
        },
        |message| (*message).to_owned(),
    )
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use std::sync::Arc;

    use tokio::{
        sync::{mpsc, oneshot},
        time::{Duration, timeout},
    };
    use wasmtime::{Config, Engine, Store};

    use super::{ControlMessage, DriverState, Lifecycle, run_concurrent_driver};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn submission_close_waits_for_owner_control() {
        submission_close_waits_for_owner_control_in().await;
    }

    async fn submission_close_waits_for_owner_control_in() {
        let mut config = Config::new();
        config.wasm_component_model(true);
        config.wasm_component_model_async(true);
        config.concurrency_support(true);
        let engine = Engine::new(&config).expect("test engine");
        let store = Store::new(&engine, ());
        let (sender, receiver) = mpsc::channel(1);
        let (_accessor_sender, accessor_receiver) = mpsc::unbounded_channel();
        let (control_sender, control_receiver) = mpsc::unbounded_channel();
        let lifecycle = Lifecycle::new();
        let (ready_sender, ready) = oneshot::channel();
        let driver = tokio::spawn(run_concurrent_driver(
            store,
            receiver,
            accessor_receiver,
            control_receiver,
            Arc::clone(&lifecycle),
            ready_sender,
            "test",
        ));

        timeout(Duration::from_secs(10), async {
            ready.await.expect("driver should become ready");
            drop(sender);
            while lifecycle.state() != DriverState::Draining {
                tokio::task::yield_now().await;
            }
            assert!(control_sender.send(ControlMessage::Dropped).is_ok());
            driver.await.expect("driver task should finish");
        })
        .await
        .expect("owner control should stop the driver");

        let mut join = lifecycle.subscribe();
        let error = join
            .wait()
            .await
            .expect_err("owner drop should fail the driver");
        assert!(error.to_string().contains("control was dropped"));
    }

    #[test]
    fn expired_guest_group_cannot_inherit_a_new_root_call() {
        use super::{ReentryContext, ReentryState};
        use crate::origin::TaskOrigin;
        let state = std::sync::Arc::new(ReentryState::new());
        let reentry = ReentryContext {
            admission_id: 1,
            chain_id: 1,
            depth: 0,
            packet_writer: None,
        };
        let root = state.enter_active_context(reentry);
        let group = TaskOrigin {
            id: root.id,
            region: None,
        };
        assert!(state.context_for_origin(&group).is_some());
        drop(root);
        let _other = state.enter_active_context(ReentryContext {
            chain_id: 2,
            ..reentry
        });
        assert!(state.context_for_origin(&group).is_none());
    }

    #[test]
    fn expired_subtask_cannot_borrow_its_parent_or_a_sibling_invocation() {
        use super::{ReentryContext, ReentryState};
        use crate::origin::TaskOrigin;
        let state = std::sync::Arc::new(ReentryState::new());
        let reentry = ReentryContext {
            admission_id: 1,
            chain_id: 1,
            depth: 0,
            packet_writer: None,
        };
        let parent = state.enter_active_context(reentry);
        let child = ReentryContext {
            packet_writer: None,
            ..reentry.child().expect("first nested call")
        };
        let nested = state.enter_active_context(child);
        let group = TaskOrigin {
            id: nested.id,
            region: None,
        };
        assert_eq!(
            state.context_for_origin(&group).expect("nested invocation"),
            child
        );
        drop(nested);
        let _sibling = state.enter_active_context(child);
        assert!(state.context_for_origin(&group).is_none());
        assert_eq!(
            state
                .context_for_origin(&TaskOrigin {
                    id: parent.id,
                    region: None
                })
                .expect("parent invocation"),
            reentry,
        );
    }

    #[test]
    fn native_concurrent_export_does_not_deadlock_single_blocking_thread() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .expect("single-blocking-thread test runtime");

        runtime.block_on(async {
            struct HandleSpawner(tokio::runtime::Handle);
            impl crate::RuntimeSpawner for HandleSpawner {
                fn spawn(&self, task: crate::SpawnFuture) -> Result<(), crate::SpawnError> {
                    drop(self.0.spawn(task));
                    Ok(())
                }

                fn spawn_blocking(
                    &self,
                    task: Box<dyn FnOnce() + Send + 'static>,
                ) -> Result<(), crate::SpawnError> {
                    drop(self.0.spawn_blocking(task));
                    Ok(())
                }
            }

            let mut config = Config::new();
            config.wasm_component_model(true);
            config.wasm_component_model_async(true);
            config.concurrency_support(true);
            let engine = Engine::new(&config).expect("test engine");
            let store = Store::new(&engine, ());
            let spawner = Arc::new(HandleSpawner(tokio::runtime::Handle::current()));
            let executor = crate::StoreExecutor::start(store, crate::ReentryPolicy::new(), spawner)
                .await
                .expect("start concurrent store");
            let handle = executor.handle();

            // Simulate a concurrent native export that blocks waiting on a host import which
            // itself requires Tokio's single blocking worker.
            let result = timeout(
                Duration::from_secs(5),
                executor.call_guest(move |mut guest| {
                    Box::pin(async move {
                        guest
                            .call_native_concurrent(move || {
                                handle.run_with_accessor_blocking(|_| {
                                    Box::pin(async {
                                        tokio::task::spawn_blocking(|| 42u32)
                                            .await
                                            .map_err(wasmtime::Error::msg)
                                    })
                                })
                            })
                            .await
                    })
                }),
            )
            .await
            .expect("native export must not deadlock when max_blocking_threads == 1")
            .expect("native export should succeed");
            assert_eq!(result, 42);
            executor
                .shutdown(|_| Box::pin(async { Ok(()) }))
                .await
                .expect("shutdown store");
        });
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_guest_calls_retain_ownership_until_blocking_work_finishes() {
        struct Spawner;
        impl crate::RuntimeSpawner for Spawner {
            fn spawn(&self, task: crate::SpawnFuture) -> Result<(), crate::SpawnError> {
                drop(tokio::spawn(task));
                Ok(())
            }
            fn spawn_blocking(
                &self,
                task: Box<dyn FnOnce() + Send + 'static>,
            ) -> Result<(), crate::SpawnError> {
                drop(tokio::task::spawn_blocking(task));
                Ok(())
            }
        }
        let mut config = Config::new();
        config.wasm_component_model(true);
        config.wasm_component_model_async(true);
        config.concurrency_support(true);
        let engine = Engine::new(&config).expect("test engine");
        let executor = crate::StoreExecutor::start(
            Store::new(&engine, ()),
            crate::ReentryPolicy::new(),
            Arc::new(Spawner),
        )
        .await
        .expect("test store");
        let handle = executor.handle();
        let bridge = handle.clone();
        let owner = pumpkin_scheduler::RegionOwner::new(
            pumpkin_scheduler::RegionRoute {
                id: pumpkin_scheduler::RegionDomainId::new(9201),
                generation: 1,
            },
            (),
        );
        let session = owner.begin(owner.route()).await.expect("reserve region");
        let context = session.context();
        let (started, ready) = oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let task = tokio::spawn(async move {
            let _session = session;
            context
                .scope(handle.call_guest(move |_| {
                    Box::pin(async move {
                        bridge
                            .spawn_blocking_in_active_context(move || {
                                started.send(()).expect("report blocking start");
                                wait.recv_timeout(Duration::from_secs(5))
                                    .expect("release blocking work");
                            })
                            .await
                    })
                }))
                .await
        });
        timeout(Duration::from_secs(5), ready)
            .await
            .expect("blocking start")
            .expect("start signal");
        task.abort();
        let _ = task.await;
        assert!(
            timeout(Duration::from_millis(10), owner.begin(owner.route()))
                .await
                .is_err()
        );
        owner.stop();
        assert!(
            timeout(Duration::from_millis(10), owner.join())
                .await
                .is_err()
        );
        release.send(()).expect("release blocking work");
        timeout(Duration::from_secs(5), owner.join())
            .await
            .expect("join owner");
        executor
            .shutdown(|_| Box::pin(async { Ok(()) }))
            .await
            .expect("shutdown store");
    }
}
