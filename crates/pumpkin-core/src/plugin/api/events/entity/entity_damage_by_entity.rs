use std::sync::Arc;

use pumpkin_macros::{Event, cancellable};
use uuid::Uuid;

use crate::world::World;

/// An event that occurs when an entity takes damage from another entity.
#[cancellable]
#[derive(Event, Clone)]
#[event(writeback = "selective")]
pub struct EntityDamageByEntityEvent {
    pub world: Arc<World>,

    /// The ID of the entity taking damage.
    pub entity_id: i32,

    /// The ID of the damaging entity.
    pub damager_id: i32,

    /// The UUID of the projectile shooter / indirect owner, if different from the direct damager.
    pub shooter_uuid: Option<Uuid>,

    /// The amount of damage dealt.
    #[event(writable)]
    pub damage: f32,

    /// The damage cause.
    pub cause: String,
}
