use pumpkin_macros::{Event, cancellable};
use pumpkin_util::text::TextComponent;
use std::sync::Arc;

use super::PlayerEvent;
use crate::entity::player::Player;

/// Runs once after plain-text moderation. Changes affect only unsigned presentation.
#[cancellable]
#[derive(Event, Clone)]
#[event(writeback = "selective")]
pub struct PlayerChatRenderEvent {
    pub player: Arc<Player>,
    pub original_message: TextComponent,
    pub signature: Option<Vec<u8>>,
    /// Timestamp and salt from the Java packet, both zero for other sources.
    pub timestamp: i64,
    pub salt: i64,
    #[event(writable)]
    pub message: TextComponent,
    #[event(writable)]
    pub display_name: TextComponent,
    /// Replacing this component overrides the configured format.
    #[event(writable)]
    pub rendered: TextComponent,
    /// Empty means no delivery.
    #[event(writable)]
    pub recipients: Vec<Arc<Player>>,
}

impl PlayerEvent for PlayerChatRenderEvent {
    fn get_player(&self) -> &Arc<Player> {
        &self.player
    }
}
