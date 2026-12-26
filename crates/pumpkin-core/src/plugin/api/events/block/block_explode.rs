use std::sync::Arc;

use pumpkin_macros::{Event, cancellable};
use pumpkin_util::math::position::BlockPos;

use crate::world::World;

/// An event that occurs when a block explodes.
#[cancellable]
#[derive(Event, Clone)]
pub struct BlockExplodeEvent {
    pub world: Arc<World>,
    pub block_pos: BlockPos,
    pub yield_rate: f32,
    pub affected_blocks: Vec<BlockPos>,
}

impl BlockExplodeEvent {
    #[must_use]
    pub const fn new(
        world: Arc<World>,
        block_pos: BlockPos,
        yield_rate: f32,
        affected_blocks: Vec<BlockPos>,
    ) -> Self {
        Self {
            world,
            block_pos,
            yield_rate,
            affected_blocks,
            cancelled: false,
        }
    }
}
