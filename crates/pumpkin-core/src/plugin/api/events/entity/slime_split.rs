use pumpkin_macros::{Event, cancellable};

/// An event that occurs when a slime, magma cube or sulfur cube splits into smaller ones.
#[cancellable]
#[derive(Event, Clone)]
pub struct SlimeSplitEvent {
    /// The ID of the parent entity.
    pub entity_id: i32,

    /// The number of smaller cubes created.
    pub count: i32,
}
