use std::{
    any::Any,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, OnceLock},
};

use pumpkin_scheduler::RegionContext;
use tokio::sync::oneshot;
use wasmtime::component::{Accessor, ComponentNamedList, Func, Lift, Lower, TypedFunc};

use super::native_export::{NativeExportJob, NativeExportPool};
use crate::chain::{ReentryContext, ReentryState, RootAdmissionGuard, sync_scope};

/// Capability available while one synchronous legacy guest call is active.
///
/// Store data may only be borrowed by a synchronous closure. The underlying
/// Wasmtime Store context is never exposed outside this crate.
pub struct GuestScope<'a, T: 'static> {
    pub(super) accessor: &'a Accessor<T>,
    pub(super) guest_call_failure: Arc<GuestCallFailure>,
    pub(super) admission: RootAdmissionGuard,
    /// The chain of this call, which every guest task it starts is bound to.
    pub(super) context: ReentryContext,
    pub(super) reentry: Arc<ReentryState>,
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

#[derive(Default)]
pub(super) struct GuestCallFailure {
    message: OnceLock<String>,
}

impl GuestCallFailure {
    fn record(&self, error: &wasmtime::Error) {
        let _ = self.message.set(format!("{error:#}"));
    }

    pub(super) fn message(&self) -> Option<String> {
        self.message.get().cloned()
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
