use std::sync::Arc;

use pumpkin_macros::{Event, cancellable};
use pumpkin_util::math::position::BlockPos;

use crate::{entity::player::Player, world::World};

/// An event that occurs when a player empties a bucket.
#[cancellable]
#[derive(Event, Clone)]
pub struct PlayerBucketEmptyEvent {
    pub world: Arc<World>,

    /// The player emptying the bucket.
    pub player: Arc<Player>,

    /// The target block position where the bucket is emptied.
    pub block_pos: BlockPos,

    /// The bucket item used.
    pub bucket: String,
}

impl PlayerBucketEmptyEvent {
    #[must_use]
    pub const fn new(
        world: Arc<World>,
        player: Arc<Player>,
        block_pos: BlockPos,
        bucket: String,
    ) -> Self {
        Self {
            world,
            player,
            block_pos,
            bucket,
            cancelled: false,
        }
    }
}

/// An event that occurs when a player fills a bucket.
#[cancellable]
#[derive(Event, Clone)]
pub struct PlayerBucketFillEvent {
    pub world: Arc<World>,

    /// The player filling the bucket.
    pub player: Arc<Player>,

    /// The target block position being targeted for filling.
    pub block_pos: BlockPos,

    /// The bucket item used.
    pub bucket: String,
}

impl PlayerBucketFillEvent {
    #[must_use]
    pub const fn new(
        world: Arc<World>,
        player: Arc<Player>,
        block_pos: BlockPos,
        bucket: String,
    ) -> Self {
        Self {
            world,
            player,
            block_pos,
            bucket,
            cancelled: false,
        }
    }
}
