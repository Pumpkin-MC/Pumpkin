use std::{future::Future, pin::Pin, sync::Arc};

use pumpkin_scheduler::{RegionContext, RegionInvocationGuard};
use tokio::sync::oneshot;
use wasmtime::component::Accessor;

use super::guest_scope::{GuestCallFailure, GuestScope};
use crate::{
    chain::{ReentryContext, ReentryState, RootAdmissionGuard, scope, submitter_scope},
    origin::INVOCATION_ID,
    policy::ReentryPolicy,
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

/// The driver finishes accepted work after the caller drops its reply future.
/// Keep every reservation usable until the last poll of that work.
pub(super) struct JobRegion {
    context: Option<RegionContext>,
    _reservation: Option<RegionInvocationGuard>,
}

impl JobRegion {
    pub(super) fn capture(context: Option<RegionContext>) -> wasmtime::Result<Self> {
        Ok(Self {
            _reservation: context.as_ref().map(RegionContext::retain).transpose()?,
            context,
        })
    }

    pub(super) async fn scope<F: Future>(self, work: F) -> F::Output {
        RegionContext::scope_optional(self.context, work).await
    }
}

pub(super) enum AccessorReply<R> {
    Async(oneshot::Sender<wasmtime::Result<R>>),
    Blocking(std::sync::mpsc::SyncSender<wasmtime::Result<R>>),
}

pub(super) struct AccessorCall<F, R> {
    pub(super) call: F,
    pub(super) result: AccessorReply<R>,
    pub(super) context: Option<ReentryContext>,
    pub(super) lease: Option<RootAdmissionGuard>,
    pub(super) region: JobRegion,
    pub(super) reentry: Arc<ReentryState>,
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
            reentry,
        } = *self;
        let regional = region.context.is_some();
        Box::pin(async move {
            let output = region
                .scope(submitter_scope(context, async move {
                    // A nested import must still recognize this chain after its guest returned.
                    let _invocation = context
                        .filter(|_| regional)
                        .map(|context| reentry.enter_active_context(context));
                    call(accessor).await
                }))
                .await;
            drop(lease);
            match result {
                AccessorReply::Async(reply) => {
                    let _ = reply.send(output);
                }
                AccessorReply::Blocking(reply) => {
                    let _ = reply.send(output);
                }
            }
            Ok(())
        })
    }
}

pub(super) struct StoreCall<F, R> {
    pub(super) call: F,
    pub(super) result: oneshot::Sender<wasmtime::Result<R>>,
    pub(super) region: JobRegion,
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
        Box::pin(async move {
            let output = region
                .scope(async move { accessor.with(|mut access| call(access.data_mut())) })
                .await;
            let _ = result.send(Ok(output));
            Ok(())
        })
    }
}

pub(super) struct ShutdownStoreCall<F, R> {
    pub(super) call: F,
    pub(super) result: oneshot::Sender<wasmtime::Result<R>>,
    pub(super) policy: ReentryPolicy,
    pub(super) inherited: Option<(ReentryContext, RootAdmissionGuard)>,
    pub(super) reentry: Arc<ReentryState>,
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
    pub(super) region: JobRegion,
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
        let output = region
            .scope(scope(context, async move {
                // The reservation keeps the owner alive while queued, but shutdown
                // can still close it to new guest callbacks.
                if let Some(region) = RegionContext::current() {
                    drop(region.retain()?);
                }
                let invocation = reentry.enter_active_context(context);
                INVOCATION_ID
                    .scope(invocation.id, async move { call(guest).await })
                    .await
            }))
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
    F: for<'a> FnOnce(GuestScope<'a, T>) -> StoreFuture<'a, R> + Send + 'static,
    R: Send + 'static,
{
    fn run_concurrent(self: Box<Self>, accessor: &Accessor<T>) -> StoreFuture<'_, ()> {
        Box::pin((*self).execute(accessor))
    }
}
