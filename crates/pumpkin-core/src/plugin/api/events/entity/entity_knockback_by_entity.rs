use pumpkin_macros::{Event, cancellable};

/// An event that occurs when an entity is knocked back by another entity.
#[cancellable]
#[derive(Event, Clone)]
#[event(writeback = "selective")]
pub struct EntityKnockbackByEntityEvent {
    /// Entity ID receiving knockback.
    pub entity_id: i32,
    /// Entity ID causing knockback.
    pub hit_by_id: i32,
    /// Knockback force.
    #[event(writable)]
    pub force: f64,
    /// X velocity change.
    #[event(writable)]
    pub x: f64,
    /// Y velocity change.
    #[event(writable)]
    pub y: f64,
    /// Z velocity change.
    #[event(writable)]
    pub z: f64,
}

impl EntityKnockbackByEntityEvent {
    #[must_use]
    pub const fn new(entity_id: i32, hit_by_id: i32, force: f64, x: f64, y: f64, z: f64) -> Self {
        Self {
            entity_id,
            hit_by_id,
            force,
            x,
            y,
            z,
            cancelled: false,
        }
    }
}
