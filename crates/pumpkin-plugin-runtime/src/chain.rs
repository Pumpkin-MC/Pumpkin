use std::{
    future::Future,
    sync::{
        Arc,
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
    gate: Option<Arc<Semaphore>>,
}

pub struct RootAdmissionGuard {
    context: ReentryContext,
    acquired_at: Instant,
    permit: Option<OwnedSemaphorePermit>,
}

impl RootAdmission {
    pub fn new() -> Self {
        Self::with_serialization(true)
    }

    pub fn concurrent() -> Self {
        Self::with_serialization(false)
    }

    fn with_serialization(serialized: bool) -> Self {
        Self {
            state: Arc::new(RootAdmissionState {
                id: NEXT_ROOT_ADMISSION_ID.fetch_add(1, Ordering::Relaxed),
                next_chain_id: AtomicU64::new(1),
                gate: serialized.then(|| Arc::new(Semaphore::new(1))),
            }),
        }
    }

    pub fn is_concurrent(&self) -> bool {
        self.state.gate.is_none()
    }

    pub fn root_context(&self) -> ReentryContext {
        ReentryContext {
            admission_id: self.state.id,
            chain_id: self.state.next_chain_id.fetch_add(1, Ordering::Relaxed),
            depth: 0,
            packet_writer: None,
        }
    }

    pub fn admits(&self, context: ReentryContext) -> bool {
        context.admission_id == self.state.id
    }

    pub async fn acquire_root(&self) -> wasmtime::Result<RootAdmissionGuard> {
        let context = self.root_context();
        let waiting_since = Instant::now();
        let permit = if let Some(gate) = &self.state.gate {
            tracing::trace!(
                "Waiting for plugin call chain {} in admission {}",
                context.chain_id,
                context.admission_id
            );
            Some(
                Arc::clone(gate)
                    .acquire_owned()
                    .await
                    .map_err(|_| wasmtime::Error::msg("Plugin root admission is closed"))?,
            )
        } else {
            None
        };
        let acquired_at = Instant::now();
        tracing::trace!(
            "Admitted plugin call chain {} after {} microseconds",
            context.chain_id,
            acquired_at.duration_since(waiting_since).as_micros()
        );

        Ok(RootAdmissionGuard {
            context,
            acquired_at,
            permit,
        })
    }
}

impl RootAdmissionGuard {
    pub const fn context(&self) -> ReentryContext {
        self.context
    }
}

impl Drop for RootAdmissionGuard {
    fn drop(&mut self) {
        tracing::trace!(
            "Finished plugin call chain {} after {} microseconds",
            self.context.chain_id,
            self.acquired_at.elapsed().as_micros()
        );
        drop(self.permit.take());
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
    pub fn current() -> Option<Self> {
        REENTRY_CONTEXT.try_with(|context| *context).ok()
    }

    pub fn child(self) -> wasmtime::Result<Self> {
        if self.depth >= MAX_SYNC_REENTRY_DEPTH {
            return Err(wasmtime::Error::msg(format!(
                "Wasm plugin synchronous reentry exceeded the maximum depth of {MAX_SYNC_REENTRY_DEPTH}"
            )));
        }

        Ok(Self {
            depth: self.depth + 1,
            ..self
        })
    }
}

/// Returns the writer awaiting the active guest call, if it was invoked by a packet callback.
#[must_use]
pub fn current_packet_writer() -> Option<u64> {
    ReentryContext::current().and_then(|context| context.packet_writer)
}

tokio::task_local! {
    static REENTRY_CONTEXT: ReentryContext;
}

pub async fn scope<T>(context: ReentryContext, future: impl Future<Output = T>) -> T {
    REENTRY_CONTEXT.scope(context, future).await
}

pub fn sync_scope<T>(context: ReentryContext, operation: impl FnOnce() -> T) -> T {
    REENTRY_CONTEXT.sync_scope(context, operation)
}
