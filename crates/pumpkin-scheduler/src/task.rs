//! Requests, execution context and results for queued tasks.
//!
//! A request owns the inputs needed to start its future. Once the queue accepts
//! the request, the queue owns the task and the caller receives a [`TaskHandle`].
//! The task can finish even if the caller has already dropped the handle.

use std::{
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

use futures::channel::oneshot;

use crate::{ExecutionDomain, SchedulerError};

/// Identifies one task accepted by a scheduler.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SchedulerTaskId(pub(crate) u64);

impl SchedulerTaskId {
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Identifies a task and its place in a chain of calls.
///
/// Pass this context to [`TaskRequest::child`] to schedule related work on the
/// same queue. The child gets its own ID and inherits the first task's chain ID.
/// The scheduler checks that the parent is still active when it accepts the child.
#[derive(Clone, Debug)]
pub struct TaskContext {
    pub(crate) id: SchedulerTaskId,
    pub(crate) chain: SchedulerTaskId,
    pub(crate) parent: Option<SchedulerTaskId>,
    pub(crate) owner: Arc<()>,
    pub(crate) domain: ExecutionDomain,
}

impl TaskContext {
    #[must_use]
    pub const fn id(&self) -> SchedulerTaskId {
        self.id
    }
    #[must_use]
    pub const fn chain(&self) -> SchedulerTaskId {
        self.chain
    }
    #[must_use]
    pub const fn parent(&self) -> Option<SchedulerTaskId> {
        self.parent
    }
    #[must_use]
    pub const fn domain(&self) -> ExecutionDomain {
        self.domain
    }
}

pub type TaskFuture<T> = Pin<Box<dyn Future<Output = Result<T, SchedulerError>> + Send + 'static>>;
pub type TaskWork<T = ()> = Box<dyn FnOnce(TaskContext) -> TaskFuture<T> + Send + 'static>;

/// An asynchronous operation to run on a particular scheduler.
///
/// The scheduler calls the supplied function when the task first runs. A rejected
/// request therefore never starts the operation. Move owned inputs into the
/// function and return the result through the [`TaskHandle`].
pub struct TaskRequest<T = ()> {
    pub(crate) domain: ExecutionDomain,
    pub(crate) parent: Option<TaskContext>,
    pub(crate) retained_bytes: usize,
    pub(crate) work: TaskWork<T>,
}

impl<T> TaskRequest<T> {
    pub fn new<F, Fut>(domain: ExecutionDomain, work: F) -> Self
    where
        F: FnOnce(TaskContext) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, SchedulerError>> + Send + 'static,
    {
        Self {
            domain,
            parent: None,
            retained_bytes: std::mem::size_of::<F>().saturating_add(std::mem::size_of::<Fut>()),
            work: Box::new(move |context| Box::pin(work(context))),
        }
    }

    pub fn child<F, Fut>(parent: &TaskContext, work: F) -> Self
    where
        F: FnOnce(TaskContext) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, SchedulerError>> + Send + 'static,
    {
        let mut request = Self::new(parent.domain(), work);
        request.parent = Some(parent.clone());
        request
    }

    /// Adds the size of heap allocations the request keeps alive.
    ///
    /// The estimate starts with the size of the closure and its future. For a
    /// captured buffer, add the size of its backing allocation. This estimate
    /// is for region queues. Global and world queues limit only the task count.
    #[must_use]
    pub const fn with_retained_bytes(mut self, bytes: usize) -> Self {
        self.retained_bytes = self.retained_bytes.saturating_add(bytes);
        self
    }

    #[must_use]
    pub const fn domain(&self) -> ExecutionDomain {
        self.domain
    }
}

/// An awaitable handle to an owned task's result.
///
/// Dropping the handle does not cancel its active work.
#[must_use = "await the handle to observe task completion or failure"]
pub struct TaskHandle<T = ()> {
    pub(crate) context: TaskContext,
    pub(crate) result: oneshot::Receiver<Result<T, SchedulerError>>,
}

impl<T> TaskHandle<T> {
    #[must_use]
    pub const fn context(&self) -> &TaskContext {
        &self.context
    }
    #[must_use]
    pub const fn id(&self) -> SchedulerTaskId {
        self.context.id()
    }
    #[must_use]
    pub const fn domain(&self) -> ExecutionDomain {
        self.context.domain()
    }
}

impl<T> Future for TaskHandle<T> {
    type Output = Result<T, SchedulerError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.result)
            .poll(cx)
            .map(|result| result.unwrap_or(Err(SchedulerError::Stopped)))
    }
}
