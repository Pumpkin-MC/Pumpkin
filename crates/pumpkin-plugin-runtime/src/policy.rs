use std::future::Future;

use crate::chain::{ReentryContext, RootAdmission, RootAdmissionGuard, scope};

mod sealed {
    pub trait StorePolicy {}
}

#[doc(hidden)]
pub trait StorePolicy: sealed::StorePolicy + Clone + Send + Sync + 'static {
    const NAME: &'static str;

    /// A lease on the admission of `context`'s chain while that chain still holds it.
    #[doc(hidden)]
    fn lease(&self, context: ReentryContext) -> Option<RootAdmissionGuard>;
}

/// Controls whether unrelated plugin calls can run while another call is waiting.
///
/// Calls back into the same operation keep the same call context, allowing synchronous reentry.
/// When region scheduling is enabled, unrelated calls can progress while region locks protect game state.
#[derive(Clone, Debug)]
pub struct ReentryPolicy {
    root_admission: RootAdmission,
}

impl ReentryPolicy {
    pub const NAME: &'static str = "ReentryPolicy";

    /// Allows one independent plugin call at a time, including its nested callbacks.
    /// Share this policy across Stores that can call each other synchronously.
    #[must_use]
    pub fn new() -> Self {
        Self {
            root_admission: RootAdmission::new(),
        }
    }

    /// Allows unrelated plugin calls to run concurrently. A plugin waiting for a
    /// region must leave the region free to call back into another plugin.
    /// Guest calls can interleave across awaits in the same Store. Synchronous
    /// borrows of Store data still run one at a time.
    #[must_use]
    pub fn concurrent() -> Self {
        Self {
            root_admission: RootAdmission::concurrent(),
        }
    }

    #[must_use]
    pub fn is_concurrent(&self) -> bool {
        self.root_admission.is_concurrent()
    }

    /// A policy whose detached work keeps a root's admission for `grace` after the root
    /// ended, instead of [`crate::chain::DETACHED_ADMISSION_GRACE`].
    #[cfg(test)]
    pub(crate) fn with_detached_grace(grace: std::time::Duration) -> Self {
        Self {
            root_admission: RootAdmission::with_detached_grace(grace),
        }
    }

    /// The current context with a lease on its chain's admission, or `None` when there
    /// is no live chain to join and the caller must take a root admission.
    pub(crate) fn inherited_context(
        &self,
    ) -> wasmtime::Result<Option<(ReentryContext, RootAdmissionGuard)>> {
        let Some(context) = ReentryContext::current() else {
            return Ok(None);
        };
        let Some(lease) = self.root_admission.lease(context) else {
            return Ok(None);
        };
        Ok(Some((context.within_depth_limit()?, lease)))
    }

    pub(crate) async fn acquire_root(&self) -> wasmtime::Result<RootAdmissionGuard> {
        self.root_admission.acquire_root().await
    }

    /// Runs Store bootstrap work under the same admission authority used by
    /// subsequent guest calls.
    pub async fn scope_bootstrap<T>(
        &self,
        future: impl Future<Output = wasmtime::Result<T>>,
    ) -> wasmtime::Result<T> {
        // The lease keeps the chain's admission until the bootstrap finishes.
        let inherited = self.inherited_context()?;
        if let Some((context, _lease)) = inherited {
            tracing::trace!(
                wasm_plugin_admission_id = context.admission_id,
                wasm_plugin_chain_id = context.chain_id,
                wasm_plugin_reentry_depth = context.depth,
                "Inherited legacy Wasm plugin root admission"
            );
            return scope(context, future).await;
        }

        let admission = self.acquire_root().await?;
        let context = admission.context();
        let output = scope(context, future).await;
        drop(admission);
        output
    }
}

impl Default for ReentryPolicy {
    fn default() -> Self {
        Self::new()
    }
}

impl sealed::StorePolicy for ReentryPolicy {}

impl StorePolicy for ReentryPolicy {
    const NAME: &'static str = Self::NAME;

    fn lease(&self, context: ReentryContext) -> Option<RootAdmissionGuard> {
        self.root_admission.lease(context)
    }
}
