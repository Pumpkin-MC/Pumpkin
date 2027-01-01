use pumpkin_macros::{Event, cancellable};
use pumpkin_util::math::position::BlockPos;

/// An event that occurs when an entity changes a block in the world.
#[cancellable]
#[derive(Event, Clone)]
#[event(writeback = "selective")]
pub struct EntityChangeBlockEvent {
    /// The ID of the entity.
    pub entity_id: i32,
    /// Position of the block.
    pub block_pos: BlockPos,
    /// The new block state identifier.
    #[event(writable)]
    pub new_block: String,
}

impl EntityChangeBlockEvent {
    #[must_use]
    pub const fn new(entity_id: i32, block_pos: BlockPos, new_block: String) -> Self {
        Self {
            entity_id,
            block_pos,
            new_block,
            cancelled: false,
        }
    }
}
