use std::sync::Arc;

use crate::entity::EntityBase;
use crate::entity::player::Player;
use pumpkin_macros::{Event, cancellable};
use pumpkin_protocol::java::server::play::ActionType;
use pumpkin_util::math::vector3::Vector3;

use super::PlayerEvent;

/// Event that is triggered when a player interacts with an entity.
///
/// This event is fired for all entity interaction types: interact (right-click),
/// attack (left-click), and interact-at (right-click at specific position).
/// It can be cancelled to prevent the default interaction behavior.
#[cancellable]
#[derive(Event, Clone)]
#[event(writeback = "selective")]
pub struct PlayerInteractEntityEvent {
    /// The player who performed the interaction.
    pub player: Arc<Player>,

    /// The entity that was interacted with.
    #[event(writable)]
    pub target: Arc<dyn EntityBase>,

    /// The type of interaction (Interact, Attack, or `InteractAt`).
    #[event(writable)]
    pub action: ActionType,

    /// The position on the entity that was clicked (only for `InteractAt`).
    #[event(hidden = "none")]
    pub target_position: Option<Vector3<f64>>,

    /// Whether the player was sneaking during the interaction.
    #[event(writable)]
    pub sneaking: bool,
}

impl PlayerInteractEntityEvent {
    pub fn new(
        player: &Arc<Player>,
        target: Arc<dyn EntityBase>,
        action: ActionType,
        target_position: Option<Vector3<f64>>,
        sneaking: bool,
    ) -> Self {
        Self {
            player: Arc::clone(player),
            target,
            action,
            target_position,
            sneaking,
            cancelled: false,
        }
    }
}

impl PlayerEvent for PlayerInteractEntityEvent {
    fn get_player(&self) -> &Arc<Player> {
        &self.player
    }
}
