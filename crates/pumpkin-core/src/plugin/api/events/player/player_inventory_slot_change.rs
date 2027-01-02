use crate::entity::player::Player;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_macros::Event;
use std::sync::Arc;

use super::PlayerEvent;

/// Fired after a slot in a player's inventory (0..36 main storage, 36..40 armor
/// `[boots, leggings, chestplate, helmet]`, 40 offhand) changes.
#[derive(Event, Clone)]
#[event(writeback = "selective")]
pub struct PlayerInventorySlotChangeEvent {
    pub player: Arc<Player>,
    pub slot: u32,
    pub old_item: Option<ItemStack>,
    pub new_item: Option<ItemStack>,
}

impl PlayerInventorySlotChangeEvent {
    #[must_use]
    pub const fn new(
        player: Arc<Player>,
        slot: u32,
        old_item: Option<ItemStack>,
        new_item: Option<ItemStack>,
    ) -> Self {
        Self {
            player,
            slot,
            old_item,
            new_item,
        }
    }
}

impl PlayerEvent for PlayerInventorySlotChangeEvent {
    fn get_player(&self) -> &Arc<Player> {
        &self.player
    }
}
