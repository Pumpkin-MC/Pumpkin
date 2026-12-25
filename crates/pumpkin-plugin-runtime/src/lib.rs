mod chain;
mod executor;
mod lifecycle;
mod policy;
mod spawn;

pub use chain::{current_packet_writer, in_chat_callback};
pub use executor::{
    LegacyGuestScope, LegacyStore, StoreDataMut, StoreExecutor, StoreFuture, StoreHandle,
};
pub use lifecycle::{DriverError, DriverJoin, DriverState};
pub use policy::{LegacySyncReentry, StorePolicy};
pub use spawn::{RuntimeSpawner, SpawnError, SpawnFuture};

#[cfg(test)]
pub(crate) use chain::MAX_SYNC_REENTRY_DEPTH;

#[cfg(test)]
#[expect(
    clippy::expect_used,
    reason = "tests fail on a broken setup instead of handling it"
)]
mod tests;
