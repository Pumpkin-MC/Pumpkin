use std::sync::Arc;

use pumpkin_data::Block;
use pumpkin_macros::{Event, cancellable};
use pumpkin_util::math::position::BlockPos;

use crate::world::World;

use super::BlockEvent;

/// An event that occurs when a block is destroyed because its supporting block was removed
/// or its neighbor state became invalid (e.g. signs, torches, doors, rails).
#[cancellable]
#[derive(Event, Clone)]
pub struct BlockDestroyEvent {
    pub world: Arc<World>,
    pub block: &'static Block,
    pub block_pos: BlockPos,
    pub should_drop: bool,
}

impl BlockDestroyEvent {
    #[must_use]
    pub const fn new(
        world: Arc<World>,
        block: &'static Block,
        block_pos: BlockPos,
        should_drop: bool,
    ) -> Self {
        Self {
            world,
            block,
            block_pos,
            should_drop,
            cancelled: false,
        }
    }
}

impl BlockEvent for BlockDestroyEvent {
    fn get_block(&self) -> &'static Block {
        self.block
    }
}
