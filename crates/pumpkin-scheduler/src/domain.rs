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

/// Selects the scheduler responsible for a task.
///
/// Each domain polls one task at a time. If a task waits for a result, another task can run,
/// so completion order can differ from queue order.
///
/// Pass owned inputs when sending work to another domain and return an owned result. Do not
///
/// carry borrowed game state or lock guards across the await. This scheduler routes Global,
/// World, and Region tasks; callers must route Entity and External tasks.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ExecutionDomain {
    /// Queues server-wide lifecycle and registry work.
    /// Gameplay still needs the locks for the regions it accesses.
    Global,

    /// Queues world lifecycle work and shared settings such as weather and time.
    /// This queue does not lock gameplay regions for the task.
    World(WorldDomainId),

    /// Queues work for one world region.
    ///
    /// Keep the region locked while chunk ticks, block entities, scheduled block work,
    /// spawning, or events for that region run. Unrelated regions can run in parallel when
    /// their interactions do not overlap.
    Region(RegionDomainId),

    /// Identifies work for a player or entity that can move between regions. Callers must
    ///
    /// route each operation through the entity's current region. Teleports, dimension changes,
    /// mounting, spawning, and despawning must update or clear the old region assignment before
    /// more work runs.
    Entity(EntityDomainId),

    /// Identifies work from an external integration or completion source. Callers must route
    /// this work themselves. Use Tokio for socket, filesystem, and other asynchronous I/O.
    External(ExternalDomainId),
}
