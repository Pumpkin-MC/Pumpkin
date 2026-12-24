use std::{future::Future, pin::Pin, sync::Arc};

use tokio::sync::oneshot;
use wasmtime::component::Accessor;

use super::guest_scope::{GuestCallFailure, LegacyGuestScope};
use crate::{
    chain::{ReentryContext, ReentryState, RootAdmissionGuard, scope, submitter_scope},
    policy::LegacySyncReentry,
};

pub type StoreFuture<'a, R> = Pin<Box<dyn Future<Output = wasmtime::Result<R>> + Send + 'a>>;

pub(super) trait StoreJob<T>: Send {
    fn run_concurrent(self: Box<Self>, accessor: &Accessor<T>) -> StoreFuture<'_, ()>;
}

pub(super) trait GuestStoreJob<T>: Send {
    fn run_concurrent(self: Box<Self>, accessor: &Accessor<T>) -> StoreFuture<'_, ()>;
}

pub(super) trait AccessorJob<T>: Send {
    fn run(self: Box<Self>, accessor: &Accessor<T>) -> StoreFuture<'_, ()>;
}

// TODO: merge with `BlockingAccessorCall`; only the reply channel differs.
pub(super) struct AccessorCall<F, R> {
    pub(super) call: F,
    pub(super) result: oneshot::Sender<wasmtime::Result<R>>,
    pub(super) context: Option<ReentryContext>,
    pub(super) lease: Option<RootAdmissionGuard>,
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
        } = *self;
        Box::pin(submitter_scope(context, async move {
            let output = call(accessor).await;
            let _ = result.send(output);
            drop(lease);
            Ok(())
        }))
    }
}

pub(super) struct BlockingAccessorCall<F, R> {
    pub(super) call: F,
    pub(super) result: std::sync::mpsc::SyncSender<wasmtime::Result<R>>,
    pub(super) context: Option<ReentryContext>,
    pub(super) lease: Option<RootAdmissionGuard>,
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
        } = *self;
        Box::pin(submitter_scope(context, async move {
            let output = call(accessor).await;
            let _ = result.send(output);
            drop(lease);
            Ok(())
        }))
    }
}

pub(super) struct StoreCall<F, R> {
    pub(super) call: F,
    pub(super) result: oneshot::Sender<wasmtime::Result<R>>,
}

impl<T, F, R> StoreJob<T> for StoreCall<F, R>
where
    T: Send + 'static,
    F: FnOnce(&mut T) -> R + Send + 'static,
    R: Send + 'static,
{
    fn run_concurrent(self: Box<Self>, accessor: &Accessor<T>) -> StoreFuture<'_, ()> {
        let Self { call, result } = *self;
        let output = accessor.with(|mut access| call(access.data_mut()));
        let _ = result.send(Ok(output));
        Box::pin(std::future::ready(Ok(())))
    }
}

pub(super) struct ShutdownStoreCall<F, R> {
    pub(super) call: F,
    pub(super) result: oneshot::Sender<wasmtime::Result<R>>,
    pub(super) policy: LegacySyncReentry,
    pub(super) inherited: Option<(ReentryContext, RootAdmissionGuard)>,
    pub(super) reentry: Arc<ReentryState>,
}

impl<T, F, R> StoreJob<T> for ShutdownStoreCall<F, R>
where
    T: Send + 'static,
    F: for<'a> FnOnce(LegacyGuestScope<'a, T>) -> StoreFuture<'a, R> + Send + 'static,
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
            let guest = LegacyGuestScope {
                accessor,
                guest_call_failure: Arc::new(GuestCallFailure::default()),
                admission: admission.clone(),
                context,
                reentry: Arc::clone(&reentry),
            };
            let output = scope(context, async move {
                let _active_context = reentry.enter_active_context(context);
                call(guest).await
            })
            .await;
            drop(admission);
            match output {
                Ok(value) => {
                    let _ = result.send(Ok(value));
                    Ok(())
                }
                Err(error) => {
                    let message = format!("{error:#}");
                    let _ = result.send(Err(error));
                    Err(wasmtime::Error::msg(message))
                }
            }
        })
    }
}

pub(super) struct GuestStoreCall<F, R> {
    pub(super) call: F,
    pub(super) result: oneshot::Sender<wasmtime::Result<R>>,
    pub(super) context: ReentryContext,
    pub(super) reentry: Arc<ReentryState>,
    pub(super) guest_call_failure: Arc<GuestCallFailure>,
    /// The root's admission or a lease on it, held until the call finishes.
    pub(super) root_admission: RootAdmissionGuard,
}

impl<F, R> GuestStoreCall<F, R>
where
    R: Send + 'static,
{
    async fn execute<T>(self, accessor: &Accessor<T>) -> wasmtime::Result<()>
    where
        T: Send + 'static,
        F: for<'scope> FnOnce(LegacyGuestScope<'scope, T>) -> StoreFuture<'scope, R>
            + Send
            + 'static,
    {
        let Self {
            call,
            result,
            context,
            reentry,
            guest_call_failure,
            root_admission,
        } = self;
        // A detached chain can expire while this job is waiting in the Store queue.
        if !root_admission.is_current() {
            let _ = result.send(Err(wasmtime::Error::msg(
                "Wasm plugin call admission expired before execution",
            )));
            return Ok(());
        }
        let guest = LegacyGuestScope {
            accessor,
            guest_call_failure: Arc::clone(&guest_call_failure),
            admission: root_admission.clone(),
            context,
            reentry: Arc::clone(&reentry),
        };
        let output = scope(context, async move {
            let _active_context = reentry.enter_active_context(context);
            call(guest).await
        })
        .await;
        let guest_call_failure = guest_call_failure.message();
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
    F: for<'a> FnOnce(LegacyGuestScope<'a, T>) -> StoreFuture<'a, R> + Send + 'static,
    R: Send + 'static,
{
    fn run_concurrent(self: Box<Self>, accessor: &Accessor<T>) -> StoreFuture<'_, ()> {
        Box::pin((*self).execute(accessor))
    }
}
