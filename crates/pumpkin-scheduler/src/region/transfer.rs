//! Transfers state between two distinct regions.
//!
//! The source and destination can exchange roles in concurrent transfers.
//! Acquire both reservations in the same order for either direction, then
//! present the states to the caller in the order it supplied. A transfer can
//! check both revisions before making the first change.

use futures::FutureExt;
use std::sync::Arc;

use super::{RegionDependency, RegionOwner, RegionOwnerToken, RegionSession, RegionState};
use crate::SchedulerError;

impl<S: Send + 'static> RegionOwner<S> {
    /// Reserves two regions and returns their sessions in argument order.
    ///
    /// Call this from outside an existing session. Opposing transfers acquire
    /// their reservations in the same order so neither can hold the region
    /// the other needs. The caller can await both without borrowing either
    /// state.
    pub async fn begin_pair(
        &self,
        other: &Self,
    ) -> Result<(RegionSession<S>, RegionSession<S>), SchedulerError> {
        if Arc::ptr_eq(&self.identity, &other.identity) {
            return Err(SchedulerError::DuplicateRegionOwner);
        }
        let acquire = async {
            let reverse = Arc::as_ptr(&self.identity) > Arc::as_ptr(&other.identity);
            let (first, second) = if reverse {
                (other, self)
            } else {
                (self, other)
            };
            let held = first.begin(first.route).await?;
            let mut next = std::pin::pin!(second.begin(second.route));
            let acquired = match futures::poll!(&mut next) {
                std::task::Poll::Ready(result) => result?,
                std::task::Poll::Pending => {
                    // A callback in the second region may need the first one.
                    let _waiting = RegionDependency::new(&held.context(), second)?;
                    next.await?
                }
            };
            Ok(if reverse {
                (acquired, held)
            } else {
                (held, acquired)
            })
        }
        .fuse();
        let stopped = self.stopped.clone().fuse();
        let other_stopped = other.stopped.clone().fuse();
        futures::pin_mut!(acquire, stopped, other_stopped);
        futures::select_biased! {
            _ = stopped => Err(SchedulerError::Stopped),
            _ = other_stopped => Err(SchedulerError::Stopped),
            result = acquire => result,
        }
    }
}

impl<S: Send + 'static> RegionSession<S> {
    /// Changes both states in one synchronous step after validating both revisions.
    ///
    /// The closure must not await, call plugins, or acquire another owner. A panic
    /// invalidates both states because either one may have been partly modified.
    pub fn step_with<R>(
        &self,
        other: &Self,
        expected_revisions: (Option<u64>, Option<u64>),
        operation: impl for<'a, 'b> FnOnce(
            &'a mut S,
            RegionOwnerToken<'a>,
            &'b mut S,
            RegionOwnerToken<'b>,
        ) -> R,
    ) -> Result<R, SchedulerError> {
        if Arc::ptr_eq(&self.owner.identity, &other.owner.identity) {
            return Err(SchedulerError::DuplicateRegionOwner);
        }
        // Use the reservation order for state locks as well. Inline steps can
        // still be finishing when a session starts.
        let (mut first, mut second) =
            if Arc::as_ptr(&self.owner.identity) < Arc::as_ptr(&other.owner.identity) {
                let first = self
                    .owner
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let second = other
                    .owner
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                (first, second)
            } else {
                let second = other
                    .owner
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let first = self
                    .owner
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                (first, second)
            };
        self.commit_pair(
            other,
            &mut first,
            &mut second,
            expected_revisions,
            operation,
        )
    }

    fn commit_pair<R>(
        &self,
        other: &Self,
        first: &mut RegionState<S>,
        second: &mut RegionState<S>,
        expected: (Option<u64>, Option<u64>),
        operation: impl for<'a, 'b> FnOnce(
            &'a mut S,
            RegionOwnerToken<'a>,
            &'b mut S,
            RegionOwnerToken<'b>,
        ) -> R,
    ) -> Result<R, SchedulerError> {
        let first_revision =
            first.prepare_step(self.owner.route, Some(&self.context), expected.0)?;
        let second_revision =
            second.prepare_step(other.owner.route, Some(&other.context), expected.1)?;
        let first_state = first.state.as_mut().ok_or(SchedulerError::Stopped)?;
        let second_state = second.state.as_mut().ok_or(SchedulerError::Stopped)?;
        let output = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            operation(
                first_state,
                self.owner.token(first_revision),
                second_state,
                other.owner.token(second_revision),
            )
        }));
        match output {
            Ok(output) => {
                first.revision = first_revision;
                second.revision = second_revision;
                Ok(output)
            }
            Err(payload) => {
                first.invalidate();
                second.invalidate();
                std::panic::resume_unwind(payload)
            }
        }
    }
}
