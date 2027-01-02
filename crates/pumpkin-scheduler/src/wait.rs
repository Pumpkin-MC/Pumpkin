//! A child must not join a task tracker that is waiting for the child.

use crate::{CpuWorkClass, RegionContext, RegionDomainId};
use std::sync::{Arc, OnceLock, Weak};

/// Identifies a task tracker or callback dispatcher.
/// Children inherit the caller's wait restrictions without reserving its region.
#[derive(Default)]
pub struct WaitScope(Arc<()>);

struct Invocation {
    scope: Arc<()>,
    active: OnceLock<Arc<()>>,
    parents: Vec<Caller>,
}

#[derive(Clone)]
struct Caller {
    scope: Arc<()>,
    active: Weak<()>,
    worker: Option<CpuWorkClass>,
    region: Option<RegionDomainId>,
}

tokio::task_local! {
    static TASK: Invocation;
    static CALLBACK: Invocation;
}

impl Invocation {
    fn inherit(&mut self, parent: &Self, callback: bool) {
        let (worker, region) = if callback {
            RegionContext::direct_waits()
        } else {
            (None, None)
        };
        self.parents.reserve(1 + parent.parents.len());
        self.parents.push(Caller {
            scope: parent.scope.clone(),
            active: Arc::downgrade(parent.active.get_or_init(Arc::default)),
            worker,
            region,
        });
        // An ancestor can still be waiting after the immediate caller exits.
        self.parents.extend(
            parent
                .parents
                .iter()
                .filter(|caller| caller.active.strong_count() != 0)
                .cloned(),
        );
    }

    fn inherited<T>(&self, select: impl Fn(&Caller) -> Option<T>) -> Option<T> {
        self.parents
            .iter()
            .filter(|caller| caller.active.strong_count() != 0)
            .find_map(select)
    }
}

impl WaitScope {
    fn root(&self) -> Invocation {
        Invocation {
            scope: self.0.clone(),
            active: OnceLock::new(),
            parents: Vec::new(),
        }
    }

    fn dispatch(&self) -> Invocation {
        let mut current = self.root();
        let _ = CALLBACK.try_with(|parent| current.inherit(parent, true));
        current
    }

    /// Captures the caller's wait restrictions before the task changes workers.
    pub fn track<F: Future>(&self, task: F) -> impl Future<Output = F::Output> + use<F> {
        let mut current = self.dispatch();
        let _ = TASK.try_with(|parent| current.inherit(parent, false));
        TASK.scope(current, task)
    }

    /// Tracks detached work independently of the caller's waits.
    pub fn detached<F: Future>(&self, task: F) -> impl Future<Output = F::Output> + use<F> {
        TASK.scope(self.root(), task)
    }

    /// Tracks a callback that can keep its caller's CPU worker or region busy.
    pub fn callback<F: Future>(&self, task: F) -> impl Future<Output = F::Output> + use<F> {
        CALLBACK.scope(self.dispatch(), task)
    }

    /// Applies the caller's wait restrictions to a synchronous callback.
    pub fn callback_sync<T>(&self, work: impl FnOnce() -> T) -> T {
        CALLBACK.sync_scope(self.dispatch(), work)
    }

    /// Returns whether joining this scope could wait for the current task.
    #[must_use]
    pub fn is_current(&self) -> bool {
        let contains = |current: &Invocation| {
            Arc::ptr_eq(&current.scope, &self.0)
                || current
                    .inherited(|caller| Arc::ptr_eq(&caller.scope, &self.0).then_some(()))
                    .is_some()
        };
        TASK.try_with(contains).unwrap_or(false) || CALLBACK.try_with(contains).unwrap_or(false)
    }

    pub(crate) fn worker() -> Option<CpuWorkClass> {
        TASK.try_with(|current| current.inherited(|caller| caller.worker))
            .ok()
            .flatten()
    }

    pub(crate) fn region() -> Option<RegionDomainId> {
        TASK.try_with(|current| current.inherited(|caller| caller.region))
            .ok()
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancelling_a_child_releases_only_its_own_wait()
    -> Result<(), Box<dyn std::error::Error>> {
        let callback = Arc::new(WaitScope::default());
        let middle = Arc::new(WaitScope::default());
        let (ready, receive) = tokio::sync::oneshot::channel();
        let observers = (callback.clone(), middle.clone());
        callback
            .callback(async {
                let task = tokio::spawn(middle.track(async move {
                    let child = WaitScope::default()
                        .track(async move { (observers.0.is_current(), observers.1.is_current()) });
                    let _ = ready.send(child);
                    std::future::pending::<()>().await;
                }));
                let child = receive.await?;
                task.abort();
                assert!(matches!(task.await, Err(error) if error.is_cancelled()));
                assert_eq!(tokio::spawn(child).await?, (true, false));
                Ok(())
            })
            .await
    }

    #[tokio::test]
    async fn a_deferred_job_can_wait_for_the_callback_that_queued_it()
    -> Result<(), Box<dyn std::error::Error>> {
        let callback = Arc::new(WaitScope::default());
        let tracker = Arc::new(WaitScope::default());
        let observers = (callback.clone(), tracker.clone());
        let active =
            callback
                .callback(async {
                    tokio::spawn(tracker.detached(async move {
                        (observers.0.is_current(), observers.1.is_current())
                    }))
                    .await
                })
                .await?;
        assert_eq!(active, (false, true));
        Ok(())
    }
}
