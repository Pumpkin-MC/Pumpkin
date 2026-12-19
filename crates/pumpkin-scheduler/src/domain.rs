//! Identifies the scope of a task independently of the thread that runs it.
//!
//! Each world and region has its own identifier. A scheduler checks the domain
//! on submission so a request cannot enter another world's or region's queue.

macro_rules! domain_id {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        pub struct $name(u64);

        impl $name {
            #[must_use]
            pub const fn new(value: u64) -> Self {
                Self(value)
            }

            #[must_use]
            pub const fn get(self) -> u64 {
                self.0
            }
        }
    };
}

domain_id!(WorldDomainId);
domain_id!(RegionDomainId);
domain_id!(EntityDomainId);
domain_id!(ExternalDomainId);

/// Identifies the queue a task is intended for.
///
/// The caller selects a scheduler and submits a request for its domain. A matching
/// domain lets the scheduler accept the request. Access to live region state
/// still requires the current [`RegionRoute`](crate::RegionRoute) and its owner.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ExecutionDomain {
    /// Server-wide work, such as a change to a shared registry.
    Global,

    /// Changes shared by one world, such as installing a new generator.
    World(WorldDomainId),

    /// Work for one region. A region can contain many chunks, players and entities.
    Region(RegionDomainId),

    /// Work that follows a player or entity between regions.
    ///
    /// The caller resolves the current region before dispatch. A teleport can
    /// change that choice while a request waits. This crate has no entity queue.
    Entity(EntityDomainId),

    /// Work routed by an external integration, such as a network service.
    /// The integration supplies its own executor.
    External(ExternalDomainId),
}
