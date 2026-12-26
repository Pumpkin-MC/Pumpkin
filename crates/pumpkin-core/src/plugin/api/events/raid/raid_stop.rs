use pumpkin_macros::{Event, cancellable};

/// An event that occurs when a raid stops.
#[cancellable]
#[derive(Event, Clone)]
#[event(writeback = "selective")]
pub struct RaidStopEvent {
    /// Reason for raid stopping.
    #[event(writable)]
    pub reason: String,
}

impl RaidStopEvent {
    #[must_use]
    pub const fn new(reason: String) -> Self {
        Self {
            reason,
            cancelled: false,
        }
    }
}
