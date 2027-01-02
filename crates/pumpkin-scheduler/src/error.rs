//! Failures reported when submitting tasks or accessing region state.
//!
//! A stale route means the caller needs to look up the region again. A stale
//! revision means the state has changed since the caller prepared its result.
//! In that case, resolving the same route again would still leave the result
//! out of date.

use thiserror::Error;

use crate::{ExecutionDomain, RegionDomainId, SchedulerTaskId};

/// An error returned by a task queue, a region owner or a CPU executor.
#[derive(Clone, Debug, Error)]
pub enum SchedulerError {
    #[error("region group has no owners")]
    EmptyRegionGroup,
    #[error("region {region:?} is not owned by this operation")]
    RegionNotOwned { region: RegionDomainId },
    #[error("region identifiers exhausted")]
    RegionIdsExhausted,
    #[error("region operation exceeded the maximum callback depth")]
    RegionReentryLimit,
    #[error("region dependency from {from:?} to {to:?} would deadlock")]
    RegionDependencyCycle {
        from: RegionDomainId,
        to: RegionDomainId,
    },
    #[error("each region owner in an operation must have a distinct route")]
    DuplicateRegionOwner,
    #[error("region {region:?} has an active operation")]
    RegionBusy { region: RegionDomainId },
    #[error("region operation has finished")]
    InactiveRegionContext,
    #[error("retained input capacity for {domain:?} is full")]
    QueueBytesFull { domain: ExecutionDomain },
    #[error("region {region:?} generation {generation} is stale")]
    StaleRegion {
        region: RegionDomainId,
        generation: u64,
    },
    #[error("region result used revision {expected}, current revision is {actual}")]
    StaleRegionRevision { expected: u64, actual: u64 },
    #[error("region state revisions exhausted")]
    RegionRevisionExhausted,
    #[error("scheduler capacity for {domain:?} is full")]
    QueueFull { domain: ExecutionDomain },
    #[error("scheduler does not support domain {domain:?}")]
    UnsupportedDomain { domain: ExecutionDomain },
    #[error("parent task belongs to a different scheduler")]
    ForeignContext,
    #[error("parent task {task:?} is no longer active or valid")]
    InactiveParent { task: SchedulerTaskId },
    #[error("scheduler task identifiers exhausted")]
    TaskIdsExhausted,
    #[error("scheduler task {task:?} panicked: {message}")]
    TaskPanicked {
        task: SchedulerTaskId,
        message: String,
    },
    #[error("scheduler driver stopped")]
    Stopped,
    #[error("scheduler executor failed: {0}")]
    Backend(String),
}
