use std::sync::Arc;

use pumpkin_macros::{Event, cancellable};
use pumpkin_util::math::position::BlockPos;

use crate::world::World;

/// Fired before a landing entity turns farmland into dirt.
#[cancellable]
#[derive(Event, Clone)]
#[event(cancel_only)]
pub struct FarmlandTrampleEvent {
    /// The world containing the farmland and entity.
    pub world: Arc<World>,
    /// The position of the farmland.
    pub block_pos: BlockPos,
    /// The entity ID of the player or mob that landed on the farmland.
    pub entity_id: i32,
}

impl FarmlandTrampleEvent {
    #[must_use]
    pub const fn new(world: Arc<World>, block_pos: BlockPos, entity_id: i32) -> Self {
        Self {
            world,
            block_pos,
            entity_id,
            cancelled: false,
        }
    }
}
