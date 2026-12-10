use std::sync::Arc;

use pumpkin_data::Block;
use pumpkin_macros::{Event, cancellable};
use pumpkin_util::math::position::BlockPos;

use crate::world::World;

/// An event that occurs when a block forms naturally (e.g. ice, snow, cobblestone).
#[cancellable]
#[derive(Event, Clone)]
pub struct BlockFormEvent {
    pub world: Arc<World>,

    /// The position where the block forms.
    pub block_pos: BlockPos,

    /// The formed block type.
    pub block: &'static Block,
}

impl BlockFormEvent {
    #[must_use]
    pub const fn new(world: Arc<World>, block_pos: BlockPos, block: &'static Block) -> Self {
        Self {
            world,
            block_pos,
            block,
            cancelled: false,
        }
    }
}
