use std::sync::Arc;

use pumpkin_macros::{Event, cancellable};
use pumpkin_util::math::position::BlockPos;

use crate::{entity::player::Player, world::World};

/// An event that occurs when a sign's text is changed.
#[cancellable]
#[derive(Event, Clone)]
pub struct SignChangeEvent {
    pub world: Arc<World>,
    pub player: Arc<Player>,
    pub block_pos: BlockPos,
    pub lines: Vec<String>,
    pub is_front_text: bool,
}

impl SignChangeEvent {
    #[must_use]
    pub const fn new(
        world: Arc<World>,
        player: Arc<Player>,
        block_pos: BlockPos,
        lines: Vec<String>,
        is_front_text: bool,
    ) -> Self {
        Self {
            world,
            player,
            block_pos,
            lines,
            is_front_text,
            cancelled: false,
        }
    }
}
