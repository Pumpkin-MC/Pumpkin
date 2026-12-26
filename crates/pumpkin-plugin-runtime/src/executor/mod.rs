mod driver;
mod guest_scope;
mod jobs;
mod native_export;

use std::{
    future::Future,
    ops::Deref,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use tokio::sync::{Mutex, mpsc, oneshot};
use wasmtime::{Store, component::Accessor};

use self::{
    driver::{ControlMessage, DriverTaskGuard, StoreMessage, run_concurrent_driver},
    guest_scope::GuestCallFailure,
    jobs::{
        AccessorCall, AccessorJob, BlockingAccessorCall, GuestStoreCall, GuestStoreJob,
        ShutdownStoreCall, StoreCall,
    },
};
use crate::{
    RuntimeSpawner,
    chain::{
        ReentryContext, ReentryState, RootAdmissionGuard, WriterCallback, driver_scope,
        import_scope, import_sync_scope,
    },
    lifecycle::{DriverError, DriverJoin, DriverState, Lifecycle},
    policy::{LegacySyncReentry, StorePolicy},
};

pub use self::{
    guest_scope::{LegacyGuestScope, StoreDataMut},
    jobs::StoreFuture,
};

const STORE_QUEUE_CAPACITY: usize = 64;

/// A guest call into a Store whose driver an import of the same chain blocks, see
/// [`crate::BlockedStore`]: the call could never start.
#[derive(Clone, Copy, Debug)]
pub struct StoreBlockedError;

impl std::fmt::Display for StoreBlockedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Wasm plugin store is blocked by the import that waits for this call")
    }
}

impl std::error::Error for StoreBlockedError {}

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
        permit.send(StoreMessage::Call(Box::new(StoreCall { call, result })));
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

impl<T> StoreHandle<T, LegacySyncReentry>
where
    T: Send + 'static,
{
    /// Queues a synchronous guest call, or routes it through the active host
    /// frame when this Store already appears in the current causal chain.
    pub async fn call_guest<R, F>(&self, call: F) -> wasmtime::Result<R>
    where
        F: for<'a> FnOnce(LegacyGuestScope<'a, T>) -> StoreFuture<'a, R> + Send + 'static,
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
        F: for<'a> FnOnce(LegacyGuestScope<'a, T>) -> StoreFuture<'a, R> + Send + 'static,
        R: Send + 'static,
    {
        if let Some(message) = self.shared.guest_call_failure.message() {
            return Err(wasmtime::Error::msg(format!(
                "Wasm plugin store failed during a guest call: {message}"
            )));
        }
        if self.shared.reentry.waits_for_current_chain() {
            return Err(StoreBlockedError.into());
        }
        // The writer waits only as long as this call is awaited, not as long as its guest tasks.
        let writer_callback = packet_writer.map(WriterCallback::wait);
        let (result, receiver) = oneshot::channel();
        let inherited_context = self.shared.policy.inherited_context()?;
        let (context, root_admission) = if let Some((context, lease)) = inherited_context {
            tracing::trace!(
                wasm_plugin_admission_id = context.admission_id,
                wasm_plugin_chain_id = context.chain_id,
                wasm_plugin_reentry_depth = context.depth,
                "Inherited legacy Wasm plugin root admission"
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
        Ok(match context {
            Some(context) => import_scope(context, future).await,
            None => future.await,
        })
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
        tokio::task::spawn_blocking(move || {
            let output = match context {
                Some(context) => import_sync_scope(context, operation),
                None => operation(),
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

impl<T> StoreExecutor<T, LegacySyncReentry>
where
    T: Send + 'static,
{
    /// Stops admission, drains accepted work, runs one final Store operation,
    /// drains Wasmtime tasks, and drops the Store.
    pub async fn shutdown<R, F>(&self, call: F) -> wasmtime::Result<R>
    where
        F: for<'a> FnOnce(LegacyGuestScope<'a, T>) -> StoreFuture<'a, R> + Send + 'static,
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

pub type LegacyStore<T> = StoreExecutor<T, LegacySyncReentry>;
