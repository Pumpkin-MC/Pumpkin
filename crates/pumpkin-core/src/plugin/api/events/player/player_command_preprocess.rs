use pumpkin_macros::{Event, cancellable};
use std::sync::Arc;

use super::PlayerEvent;
use crate::entity::player::Player;

/// Fired before a player command is executed, allowing a blocking handler
/// to modify or cancel it.
#[cancellable]
#[derive(Event, Clone)]
#[event(writeback = "selective")]
pub struct PlayerCommandPreprocessEvent {
    /// The player sending the command.
    pub player: Arc<Player>,

    /// The raw command string.
    #[event(writable)]
    pub command: String,
}

impl PlayerCommandPreprocessEvent {
    #[must_use]
    pub const fn new(player: Arc<Player>, command: String) -> Self {
        Self {
            player,
            command,
            cancelled: false,
        }
    }
}

impl PlayerEvent for PlayerCommandPreprocessEvent {
    fn get_player(&self) -> &Arc<Player> {
        &self.player
    }
}
