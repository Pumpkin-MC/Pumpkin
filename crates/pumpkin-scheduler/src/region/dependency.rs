//! Detects cycles between operations that need additional regions.
//!
//! An operation in region A can call a plugin that needs region B. If another
//! operation in B is already waiting for A, neither can finish. Before recording
//! the new dependency, follow the existing dependencies from B. Reaching A or
//! any other region held by the caller would close a cycle.
//!
//! A group can already hold several regions when it has to wait for the next
//! one. Each of those regions contributes to the dependency. Dropping the
//! request removes its entries, including when the caller cancels the wait.

use std::{
    collections::HashMap,
    future::{Future, poll_fn},
    sync::{
        Arc, Mutex, MutexGuard, Weak,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Poll, Waker},
};

use super::{RegionContext, RegionOwner, RegionReservation};
use crate::{RegionDomainId, SchedulerError};

struct WaitEdge {
    identity: Weak<()>,
    source: Weak<()>,
    session: Weak<RegionReservation>,
    target: Weak<()>,
    from: RegionDomainId,
    to: RegionDomainId,
    retained: Option<Arc<AtomicUsize>>,
}

impl WaitEdge {
    fn active(&self) -> bool {
        self.retained
            .as_ref()
            .is_none_or(|count| count.load(Ordering::Acquire) != 0)
    }
}

static REGION_WAITS: Mutex<Vec<WaitEdge>> = Mutex::new(Vec::new());

fn live_waits() -> MutexGuard<'static, Vec<WaitEdge>> {
    let mut waits = REGION_WAITS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    waits.retain(|edge| edge.identity.strong_count() != 0 && edge.session.strong_count() != 0);
    waits
}

/// Keeps a request's dependencies in the graph for the lifetime of the request.
///
/// A callback returning to a region held by its caller can reuse the existing
/// reservation without adding a dependency.
pub(super) struct RegionDependency(Arc<()>);

impl RegionDependency {
    pub(super) fn new<S>(
        source: &RegionContext,
        target: &RegionOwner<S>,
    ) -> Result<Self, SchedulerError> {
        Self::for_contexts(std::iter::once(source), target)
    }

    pub(super) fn for_contexts<'a, S>(
        sources: impl Iterator<Item = &'a RegionContext>,
        target: &RegionOwner<S>,
    ) -> Result<Self, SchedulerError> {
        Self::register(sources, &Arc::downgrade(&target.identity), target.route.id)
    }

    fn register<'a>(
        sources: impl Iterator<Item = &'a RegionContext>,
        target: &Weak<()>,
        id: RegionDomainId,
    ) -> Result<Self, SchedulerError> {
        let identity = Arc::new(());
        let mut edges = HashMap::with_capacity(sources.size_hint().0);
        for source in sources {
            if source.inner.session.strong_count() == 0 {
                return Err(SchedulerError::InactiveRegionContext);
            }
            // Children retain their callers' regions, but a detached child
            // can keep running after its parent callback has returned.
            let mut callback = source.inner.callback.as_ref().map(Arc::downgrade);
            let chain =
                std::iter::successors(Some(source), |context| context.inner.parent.as_ref());
            for (depth, context) in chain.enumerate() {
                let borrowed = depth > usize::from(source.inner.held_parents);
                for owner in std::iter::once(context).chain(&context.inner.owners) {
                    if owner.inner.session.strong_count() == 0 {
                        continue;
                    }
                    for node in std::iter::once(&owner.inner.owner).chain(callback.take().as_ref())
                    {
                        let edge = edges.entry(node.as_ptr()).or_insert_with(|| WaitEdge {
                            identity: Arc::downgrade(&identity),
                            source: node.clone(),
                            session: owner.inner.session.clone(),
                            target: target.clone(),
                            from: owner.inner.route.id,
                            to: id,
                            retained: source.inner.retained_parents.clone(),
                        });
                        // A group member can also appear as a borrowed ancestor.
                        // Its own reservation still blocks the wait after a guard drops.
                        if !borrowed {
                            edge.retained = None;
                        }
                    }
                }
            }
        }
        let mut waits = live_waits();
        check_cycle(waits.iter(), [(target.as_ptr(), id)], |owner| {
            edges
                .get(&owner)
                .filter(|edge| edge.active())
                .map(|edge| edge.from)
        })?;
        waits.extend(edges.into_values());
        Ok(Self(identity))
    }

    // A guard can turn a borrowed caller into a dependency of an already
    // pending wait. Check the new edges under the same lock as registration.
    pub(super) fn retain_parents(count: &Arc<AtomicUsize>) -> Result<(), SchedulerError> {
        let waits = live_waits();
        if count.load(Ordering::Acquire) == 0 {
            let mut held = HashMap::new();
            let mut targets = Vec::new();
            for edge in waits.iter() {
                if edge
                    .retained
                    .as_ref()
                    .is_some_and(|other| Arc::ptr_eq(other, count))
                {
                    held.insert(edge.source.as_ptr(), edge.from);
                    targets.push((edge.target.as_ptr(), edge.to));
                }
            }
            if !targets.is_empty() {
                check_cycle(waits.iter(), targets, |owner| held.get(&owner).copied())?;
            }
        }
        count.fetch_add(1, Ordering::Release);
        Ok(())
    }
}

fn check_cycle<'a>(
    waits: impl Iterator<Item = &'a WaitEdge>,
    targets: impl IntoIterator<Item = (*const (), RegionDomainId)>,
    held: impl Fn(*const ()) -> Option<RegionDomainId>,
) -> Result<(), SchedulerError> {
    // Weak references in the locked wait list keep these addresses unique
    // for the duration of the search, even if a reservation ends meanwhile.
    let mut outgoing = HashMap::<_, Vec<_>>::with_capacity(waits.size_hint().0);
    for edge in waits.filter(|edge| edge.active()) {
        outgoing
            .entry(edge.source.as_ptr())
            .or_default()
            .push(edge.target.as_ptr());
    }
    for (target, to) in targets {
        if let Some(from) = held(target) {
            return Err(SchedulerError::RegionDependencyCycle { from, to });
        }
        let mut pending = outgoing.remove(&target).unwrap_or_default();
        while let Some(owner) = pending.pop() {
            if let Some(from) = held(owner) {
                return Err(SchedulerError::RegionDependencyCycle { from, to });
            }
            // Consume each list once even when several paths reach this owner.
            if let Some(next) = outgoing.remove(&owner) {
                pending.extend(next);
            }
        }
    }
    Ok(())
}

impl Drop for RegionDependency {
    fn drop(&mut self) {
        let identity = Arc::downgrade(&self.0);
        REGION_WAITS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|edge| !Weak::ptr_eq(&edge.identity, &identity));
    }
}

#[cfg(test)]
#[tokio::test]
async fn cycle_detection_scans_the_wait_list_once_for_a_chain() -> Result<(), SchedulerError> {
    use std::cell::Cell;

    let owners: Vec<_> = (0..33)
        .map(|id| {
            RegionOwner::new(
                crate::RegionRoute {
                    id: RegionDomainId::new(id),
                    generation: 1,
                },
                (),
            )
        })
        .collect();
    let sessions =
        futures::future::try_join_all(owners.iter().map(|owner| owner.begin(owner.route())))
            .await?;
    let _dependencies = sessions
        .iter()
        .zip(&owners[1..])
        .map(|(session, next)| RegionDependency::new(&session.context(), next))
        .collect::<Result<Vec<_>, _>>()?;

    let last = sessions[owners.len() - 1].context();
    let waits = REGION_WAITS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let scans = Cell::new(0);
    let edges = waits.iter().inspect(|_| scans.set(scans.get() + 1));
    let result = check_cycle(
        edges,
        [(Arc::as_ptr(&owners[0].identity), owners[0].route.id)],
        |owner| (owner == last.inner.owner.as_ptr()).then_some(last.route().id),
    );
    let edge_count = waits.len();
    drop(waits);
    assert!(
        matches!(result, Err(SchedulerError::RegionDependencyCycle { from, .. }) if from == last.route().id)
    );
    assert_eq!(scans.get(), edge_count);
    Ok(())
}

struct TaskWait {
    target: Option<Weak<()>>,
    id: RegionDomainId,
    state: Mutex<WaitState>,
}

#[derive(Default)]
struct WaitState {
    waiter: Option<(RegionContext, RegionDependency)>,
    admission: Option<Waker>,
    admission_cancelled: bool,
    started: bool,
    completed: bool,
}

impl TaskWait {
    fn lock(&self) -> std::sync::MutexGuard<'_, WaitState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The task removes the edge on completion, even if the handle is never polled again.
pub(super) struct PendingRegionTask(Arc<TaskWait>);

impl PendingRegionTask {
    pub(super) fn new<S>(owner: &RegionOwner<S>, callback: Option<&Arc<()>>) -> (Self, RegionWait) {
        Self::create(
            owner.route.id,
            Some(Arc::downgrade(callback.unwrap_or(&owner.identity))),
        )
    }

    pub(super) fn unreserved(id: RegionDomainId) -> (Self, RegionWait) {
        Self::create(id, None)
    }

    fn create(id: RegionDomainId, target: Option<Weak<()>>) -> (Self, RegionWait) {
        let task = Arc::new(TaskWait {
            target,
            id,
            state: Mutex::new(WaitState::default()),
        });
        (Self(task.clone()), RegionWait(task))
    }

    pub(super) fn check_start(&self) -> Result<(), SchedulerError> {
        let mut state = self.0.lock();
        if state.admission_cancelled {
            return Err(SchedulerError::Stopped);
        }
        state.started = true;
        state.admission = None;
        Ok(())
    }

    // A failed wait must also wake a task parked on a busy owner so that it
    // can release its queue slot and byte permit without running the mutation.
    pub(super) async fn admit<T>(
        &self,
        mut admission: std::pin::Pin<&mut impl Future<Output = Result<T, SchedulerError>>>,
    ) -> Result<T, SchedulerError> {
        let mut started = false;
        poll_fn(|cx| {
            if started {
                return admission.as_mut().poll(cx);
            }
            let mut state = self.0.lock();
            if state.admission_cancelled {
                return Poll::Ready(Err(SchedulerError::Stopped));
            }
            state.admission = Some(cx.waker().clone());
            drop(state);
            let result = admission.as_mut().poll(cx);
            let mut state = self.0.lock();
            if state.admission_cancelled {
                return Poll::Ready(Err(SchedulerError::Stopped));
            }
            started = state.started;
            if result.is_ready() {
                state.admission = None;
            }
            result
        })
        .await
    }
}

impl Drop for PendingRegionTask {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.completed = true;
        state.admission = None;
        state.waiter = None;
    }
}

/// Only a pending handle creates a wait. It may be awaited by a different
/// operation than the one that submitted the job.
#[derive(Clone)]
pub struct RegionWait(Arc<TaskWait>);

impl RegionWait {
    pub fn register(&self) -> Result<(), SchedulerError> {
        let mut state = self.0.lock();
        if state.completed {
            return Ok(());
        }
        let result = if RegionContext::must_try_lock() {
            Err(SchedulerError::RegionBusy { region: self.0.id })
        } else {
            self.track_dependency(&mut state)
        };
        if result.is_err() {
            // Wake the queued task so it can release its reservation without starting work.
            state.waiter = None;
            state.admission_cancelled = !state.started;
            let admission = state.admission.take();
            drop(state);
            if let Some(waker) = admission {
                waker.wake();
            }
        }
        result
    }

    fn track_dependency(&self, state: &mut WaitState) -> Result<(), SchedulerError> {
        let Some(target) = &self.0.target else {
            return Ok(());
        };
        let Some(source) = RegionContext::current() else {
            state.waiter = None;
            return Ok(());
        };
        if state
            .waiter
            .as_ref()
            .is_some_and(|(previous, _)| Arc::ptr_eq(&previous.inner, &source.inner))
        {
            return Ok(());
        }
        state.waiter = None;
        let edge = RegionDependency::register(std::iter::once(&source), target, self.0.id)?;
        state.waiter = Some((source, edge));
        Ok(())
    }
}

impl Drop for RegionWait {
    fn drop(&mut self) {
        self.0.lock().waiter = None;
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, task::Poll};

    use super::{REGION_WAITS, RegionOwner, SchedulerError};
    use crate::{RegionDomainId, RegionRoute};

    fn owner(id: u64) -> RegionOwner<()> {
        RegionOwner::new(
            RegionRoute {
                id: RegionDomainId::new(id),
                generation: 1,
            },
            (),
        )
    }

    fn waits_for(target: &RegionOwner<()>) -> usize {
        REGION_WAITS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|edge| edge.target.as_ptr() == Arc::as_ptr(&target.identity))
            .count()
    }

    #[tokio::test]
    async fn group_reentry_limit_is_checked_before_waiting() -> Result<(), SchedulerError> {
        let caller = owner(1);
        let session = caller.begin(caller.route()).await?;
        let mut context = session.context();
        for _ in 0..crate::region::MAXIMUM_REGION_DEPTH {
            context.set_parent(Some(context.clone()))?;
        }
        let a = owner(2);
        let b = owner(3);
        let _first = a.begin(a.route()).await?;
        let _second = b.begin(b.route()).await?;
        let group = RegionOwner::run_group(vec![a, b], |_| async { Ok(()) });
        assert!(matches!(
            futures::poll!(std::pin::pin!(context.scope(group))),
            Poll::Ready(Err(SchedulerError::RegionReentryLimit))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn a_blocked_group_tracks_every_held_owner_until_it_resumes() -> Result<(), SchedulerError>
    {
        // Skip sorting so the group locks both free regions before it has to wait.
        let owners = [owner(1), owner(2), owner(3)];
        let target = &owners[2];
        let busy = target.begin(target.route()).await?;
        let mut group = std::pin::pin!(RegionOwner::acquire_group(&owners));
        assert!(futures::poll!(&mut group).is_pending());
        assert_eq!(waits_for(target), 2);

        for held in &owners[..2] {
            let reverse = busy
                .context()
                .scope(held.run(held.route(), |_| async { Ok(()) }));
            assert!(matches!(
                futures::poll!(std::pin::pin!(reverse)),
                Poll::Ready(Err(SchedulerError::RegionDependencyCycle { .. }))
            ));
        }
        drop(busy);
        let operations = group.await?;
        assert_eq!(operations.len(), owners.len());
        assert_eq!(waits_for(target), 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_transfer_detects_a_callback_waiting_for_its_first_region()
    -> Result<(), SchedulerError> {
        let mut owners = [owner(1), owner(2)];
        owners.sort_unstable_by_key(|owner| Arc::as_ptr(&owner.identity));
        let [first, second] = owners;
        let busy = second.begin(second.route()).await?;
        let mut pair = std::pin::pin!(second.begin_pair(&first));
        assert!(futures::poll!(&mut pair).is_pending());
        let reverse = busy
            .context()
            .scope(first.run(first.route(), |_| async { Ok(()) }));
        assert!(matches!(
            futures::poll!(std::pin::pin!(reverse)),
            Poll::Ready(Err(SchedulerError::RegionDependencyCycle { .. }))
        ));
        drop(busy);
        let (a, b) = pair.await?;
        assert_eq!(a.context().route(), second.route());
        assert_eq!(b.context().route(), first.route());
        assert_eq!(waits_for(&second), 0);
        Ok(())
    }

    #[tokio::test]
    async fn cancelling_a_nested_group_removes_the_wait_for_its_parent()
    -> Result<(), SchedulerError> {
        let parent = owner(1);
        let session = parent.begin(parent.route()).await?;
        let owners = [owner(2), owner(3)];
        let target = &owners[1];
        let _busy = target.begin(target.route()).await?;
        let mut group = Box::pin(session.context().scope(RegionOwner::acquire_group(&owners)));
        assert!(futures::poll!(&mut group).is_pending());
        // The parent is also reachable through the first acquired region.
        assert_eq!(waits_for(target), 2);
        drop(group);
        assert_eq!(waits_for(target), 0);
        assert_eq!(waits_for(&owners[0]), 0);
        Ok(())
    }
}
