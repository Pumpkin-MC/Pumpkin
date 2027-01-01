mod chain;
mod executor;
mod lifecycle;
mod origin;
mod policy;
mod spawn;

pub use chain::{BlockedStore, current_packet_writer};
pub use executor::{
    GuestScope, PluginStore, StoreBlockedError, StoreDataMut, StoreExecutor, StoreFuture,
    StoreHandle, block_on_with_region,
};
pub use lifecycle::{DriverError, DriverJoin, DriverState};
pub use policy::{ReentryPolicy, StorePolicy};
pub use spawn::{RuntimeSpawner, SpawnError, SpawnFuture};

// Keep the names used by hosts built against the v0.2 runtime.
pub use executor::{GuestScope as LegacyGuestScope, PluginStore as LegacyStore};
pub use policy::ReentryPolicy as LegacySyncReentry;

#[cfg(test)]
pub(crate) use chain::MAX_SYNC_REENTRY_DEPTH;

#[cfg(test)]
#[expect(
    clippy::expect_used,
    reason = "tests fail on a broken setup instead of handling it"
)]
mod tests;
