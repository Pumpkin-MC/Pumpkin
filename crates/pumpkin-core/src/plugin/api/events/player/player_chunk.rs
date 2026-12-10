use super::PlayerEvent;
use crate::entity::player::Player;
use crate::world::World;
use pumpkin_macros::Event;
use pumpkin_util::math::vector2::Vector2;
use std::sync::Arc;

/// Fired once per batch of chunks a player's client received, resends included.
#[derive(Event, Clone)]
pub struct PlayerChunkLoadEvent {
    pub target_world: Arc<World>,
    pub player: Arc<Player>,
    pub chunks: Vec<Vector2<i32>>,
}

impl PlayerChunkLoadEvent {
    #[must_use]
    pub const fn new(
        target_world: Arc<World>,
        player: Arc<Player>,
        chunks: Vec<Vector2<i32>>,
    ) -> Self {
        Self {
            target_world,
            player,
            chunks,
        }
    }
}

impl PlayerEvent for PlayerChunkLoadEvent {
    fn get_player(&self) -> &Arc<Player> {
        &self.player
    }
}

/// Fired once per batch of previously sent chunks that were unloaded from a player's client.
#[derive(Event, Clone)]
pub struct PlayerChunkUnloadEvent {
    pub target_world: Arc<World>,
    pub player: Arc<Player>,
    pub chunks: Vec<Vector2<i32>>,
}

impl PlayerChunkUnloadEvent {
    #[must_use]
    pub const fn new(
        target_world: Arc<World>,
        player: Arc<Player>,
        chunks: Vec<Vector2<i32>>,
    ) -> Self {
        Self {
            target_world,
            player,
            chunks,
        }
    }
}

impl PlayerEvent for PlayerChunkUnloadEvent {
    fn get_player(&self) -> &Arc<Player> {
        &self.player
    }
}
