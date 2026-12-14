mod chain;
mod executor;
mod lifecycle;
mod policy;
mod spawn;

pub use chain::current_packet_writer;
pub use executor::{
    LegacyGuestScope, LegacyStore, StoreDataMut, StoreExecutor, StoreFuture, StoreHandle,
};
pub use lifecycle::{DriverError, DriverJoin, DriverState};
pub use policy::{LegacySyncReentry, StorePolicy};
pub use spawn::{RuntimeSpawner, SpawnError, SpawnFuture};

#[cfg(test)]
pub(crate) use chain::MAX_SYNC_REENTRY_DEPTH;

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
mod tests;
