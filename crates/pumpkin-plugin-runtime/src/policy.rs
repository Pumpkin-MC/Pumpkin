use std::future::Future;

use crate::chain::{ReentryContext, RootAdmission, RootAdmissionGuard, scope};

mod sealed {
    pub trait StorePolicy {}
}

#[doc(hidden)]
pub trait StorePolicy: sealed::StorePolicy + Clone + Send + Sync + 'static {
    const NAME: &'static str;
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

    /// Allows independent calls to continue while another is waiting. Callbacks keep the
    ///
    /// call chain they started in. A single gate can deadlock if a call holding a region
    /// needs a plugin callback while another call waits for that region. Calls still access
    /// each mutable Store one at a time.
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

    #[must_use]
    pub(crate) fn inherited_context(&self) -> Option<ReentryContext> {
        ReentryContext::current().filter(|context| self.root_admission.admits(*context))
    }

    pub(crate) async fn acquire_root(&self) -> wasmtime::Result<RootAdmissionGuard> {
        self.root_admission.acquire_root().await
    }

    /// Runs Store initialization with the same call limits used after startup.
    pub async fn scope_bootstrap<T>(
        &self,
        future: impl Future<Output = wasmtime::Result<T>>,
    ) -> wasmtime::Result<T> {
        if let Some(context) = self.inherited_context() {
            tracing::trace!(
                "Inherited plugin call chain {} at depth {}",
                context.chain_id,
                context.depth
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
}
