use std::sync::Arc;

use pumpkin_macros::{Event, cancellable};
use pumpkin_util::math::position::BlockPos;

use crate::world::World;

/// An event that occurs when a piston extends.
#[cancellable]
#[derive(Event, Clone)]
pub struct BlockPistonExtendEvent {
    pub world: Arc<World>,
    pub block_pos: BlockPos,
    pub direction: String,
    pub blocks: Vec<BlockPos>,
}

impl BlockPistonExtendEvent {
    #[must_use]
    pub const fn new(
        world: Arc<World>,
        block_pos: BlockPos,
        direction: String,
        blocks: Vec<BlockPos>,
    ) -> Self {
        Self {
            world,
            block_pos,
            direction,
            blocks,
            cancelled: false,
        }
    }
}

/// An event that occurs when a piston retracts.
#[cancellable]
#[derive(Event, Clone)]
pub struct BlockPistonRetractEvent {
    pub world: Arc<World>,
    pub block_pos: BlockPos,
    pub direction: String,
    pub blocks: Vec<BlockPos>,
}

impl BlockPistonRetractEvent {
    #[must_use]
    pub const fn new(
        world: Arc<World>,
        block_pos: BlockPos,
        direction: String,
        blocks: Vec<BlockPos>,
    ) -> Self {
        Self {
            world,
            block_pos,
            direction,
            blocks,
            cancelled: false,
        }
    }
}
