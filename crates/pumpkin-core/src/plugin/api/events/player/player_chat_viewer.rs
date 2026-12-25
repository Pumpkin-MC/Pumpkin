use pumpkin_macros::{Event, cancellable};
use pumpkin_util::text::TextComponent;
use std::sync::Arc;

use super::PlayerEvent;
use crate::entity::player::Player;

/// Runs only for selected recipients. Cancelling suppresses delivery to this viewer alone.
#[cancellable]
#[derive(Event, Clone)]
#[event(writeback = "selective")]
pub struct PlayerChatViewerEvent {
    pub player: Arc<Player>,
    pub viewer: Arc<Player>,
    pub original_message: TextComponent,
    pub message: TextComponent,
    pub display_name: TextComponent,
    #[event(writable)]
    pub rendered: TextComponent,
}

impl PlayerEvent for PlayerChatViewerEvent {
    fn get_player(&self) -> &Arc<Player> {
        &self.player
    }
}
