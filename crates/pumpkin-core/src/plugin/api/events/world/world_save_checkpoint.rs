use pumpkin_macros::{Event, cancellable};

/// An event that occurs before a world save collects chunks for storage.
#[cancellable]
#[derive(Event, Clone)]
pub struct WorldSaveCheckpointEvent {
    /// World name.
    pub world_name: String,
}

impl WorldSaveCheckpointEvent {
    #[must_use]
    pub const fn new(world_name: String) -> Self {
        Self {
            world_name,
            cancelled: false,
        }
    }
}
