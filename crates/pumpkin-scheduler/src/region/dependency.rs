use std::sync::{Arc, Mutex, Weak};

use super::{RegionContext, RegionOwner, RegionReservation};
use crate::SchedulerError;

struct WaitEdge {
    identity: Weak<()>,
    source: Weak<()>,
    session: Weak<RegionReservation>,
    target: Weak<()>,
}

static REGION_WAITS: Mutex<Vec<WaitEdge>> = Mutex::new(Vec::new());

/// Tracks only cross-owner requests. Ordinary ticks and same-owner callbacks
/// do not visit the dependency graph.
pub(super) struct RegionDependency(Arc<()>);

impl RegionDependency {
    pub(super) fn new<S>(
        source: &RegionContext,
        target: &RegionOwner<S>,
    ) -> Result<Self, SchedulerError> {
        Self::for_contexts(std::slice::from_ref(source), target)
    }

    pub(super) fn for_contexts<S>(
        sources: &[RegionContext],
        target: &RegionOwner<S>,
    ) -> Result<Self, SchedulerError> {
        if sources
            .iter()
            .any(|source| source.inner.session.strong_count() == 0)
        {
            return Err(SchedulerError::InactiveRegionContext);
        }
        let mut held = Vec::new();
        for source in sources {
            let mut current = Some(source);
            while let Some(context) = current {
                for owner in std::iter::once(context).chain(context.inner.owners.iter()) {
                    if owner.inner.session.strong_count() != 0
                        && !held.iter().any(|held: &&RegionContext| {
                            Weak::ptr_eq(&held.inner.owner, &owner.inner.owner)
                        })
                    {
                        held.push(owner);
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
            if let Some(source) = held
                .iter()
                .find(|source| Weak::ptr_eq(&owner, &source.inner.owner))
            {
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
        for source in held {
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
