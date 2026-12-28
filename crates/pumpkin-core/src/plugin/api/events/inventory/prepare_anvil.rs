use crate::entity::player::Player;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_macros::Event;
use std::sync::Arc;

/// An event that occurs when an item is prepared in an anvil.
#[derive(Event, Clone)]
pub struct PrepareAnvilEvent {
    /// The player using the anvil.
    pub player: Arc<Player>,

    /// The name prepared in the anvil input text field.
    pub rename_text: String,

    /// The repair cost in experience levels.
    pub repair_cost: u32,

    /// The resulting item stack prepared in the output slot. Plugins may modify or clear (`None`) it.
    #[event(extension = "prepare-anvil-details")]
    pub result: Option<ItemStack>,
}

impl PrepareAnvilEvent {
    #[must_use]
    pub const fn new(player: Arc<Player>, rename_text: String, repair_cost: u32) -> Self {
        Self {
            player,
            rename_text,
            repair_cost,
            result: None,
        }
    }

    #[must_use]
    pub fn with_result(mut self, result: Option<ItemStack>) -> Self {
        self.result = result;
        self
    }
}
