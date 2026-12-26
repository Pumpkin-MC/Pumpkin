use std::sync::Arc;

use pumpkin_data::Block;
use pumpkin_macros::{Event, cancellable};
use pumpkin_util::math::position::BlockPos;

use crate::world::World;

/// An event that occurs when a block fades or melts away (e.g. ice, snow).
#[cancellable]
#[derive(Event, Clone)]
#[event(writeback = "selective")]
pub struct BlockFadeEvent {
    #[event(writable)]
    pub world: Arc<World>,

    /// The position of the fading block.
    #[event(writable)]
    pub block_pos: BlockPos,

    /// The block fading.
    #[event(hidden = "ice")]
    pub block: &'static Block,
}

impl BlockFadeEvent {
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
