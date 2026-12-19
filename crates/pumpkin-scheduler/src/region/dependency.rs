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
    sync::{Arc, Mutex, Weak},
};

use super::{RegionContext, RegionOwner, RegionReservation};
use crate::SchedulerError;

struct WaitEdge {
    identity: Weak<()>,
    source: Weak<()>,
    session: Weak<RegionReservation>,
    target: Weak<()>,
}

static REGION_WAITS: Mutex<Vec<WaitEdge>> = Mutex::new(Vec::new());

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
        // A nested callback can inherit the same region from both its caller and the group.
        let mut held = HashMap::with_capacity(sources.size_hint().0);
        for source in sources {
            if source.inner.session.strong_count() == 0 {
                return Err(SchedulerError::InactiveRegionContext);
            }
            let mut current = Some(source);
            while let Some(context) = current {
                for owner in std::iter::once(context).chain(context.inner.owners.iter()) {
                    if owner.inner.session.strong_count() != 0 {
                        held.entry(owner.inner.owner.as_ptr()).or_insert(owner);
                    }
                }
                current = context.inner.parent.as_ref();
            }
        }
        let mut waits = REGION_WAITS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        waits.retain(|edge| edge.identity.strong_count() != 0 && edge.session.strong_count() != 0);
        let target_identity = Arc::downgrade(&target.identity);
        let mut pending = vec![target_identity.clone()];
        let mut visited = Vec::new();
        while let Some(owner) = pending.pop() {
            if let Some(source) = held.get(&owner.as_ptr()) {
                return Err(SchedulerError::RegionDependencyCycle {
                    from: source.inner.route.id,
                    to: target.route.id,
                });
            }
            if visited.iter().any(|seen| Weak::ptr_eq(seen, &owner)) {
                continue;
            }
            for edge in waits
                .iter()
                .filter(|edge| Weak::ptr_eq(&edge.source, &owner))
            {
                pending.push(edge.target.clone());
            }
            visited.push(owner);
        }
        let identity = Arc::new(());
        for source in held.into_values() {
            waits.push(WaitEdge {
                identity: Arc::downgrade(&identity),
                source: source.inner.owner.clone(),
                session: source.inner.session.clone(),
                target: target_identity.clone(),
            });
        }
        Ok(Self(identity))
    }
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
