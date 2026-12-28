use crate::entity::player::Player;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_macros::Event;
use std::sync::Arc;

/// An event that occurs when items are placed into a smithing table.
#[derive(Event, Clone)]
pub struct PrepareSmithingEvent {
    /// The player using the smithing table.
    pub player: Arc<Player>,

    /// The resulting item ID prepared in the output slot.
    pub result_item: Option<String>,

    /// The resulting item stack prepared in the output slot. Plugins may modify or clear (`None`) it.
    #[event(extension = "prepare-smithing-details")]
    pub result: Option<ItemStack>,
}

impl PrepareSmithingEvent {
    #[must_use]
    pub const fn new(player: Arc<Player>, result_item: Option<String>) -> Self {
        Self {
            player,
            result_item,
            result: None,
        }
    }

    #[must_use]
    pub fn with_result(mut self, result: Option<ItemStack>) -> Self {
        self.result_item = result
            .as_ref()
            .filter(|s| !s.is_empty())
            .map(|s| s.item.registry_key.to_string());
        self.result = result;
        self
    }
}
