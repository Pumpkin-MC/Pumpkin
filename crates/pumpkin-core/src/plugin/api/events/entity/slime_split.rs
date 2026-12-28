use pumpkin_macros::{Event, cancellable};

/// An event that occurs when a slime, magma cube or sulfur cube splits into smaller ones.
#[cancellable]
#[derive(Event, Clone)]
#[event(writeback = "selective")]
pub struct SlimeSplitEvent {
    /// The ID of the parent entity.
    pub entity_id: i32,

    /// The number of smaller cubes created.
    #[event(writable)]
    pub count: i32,
}
