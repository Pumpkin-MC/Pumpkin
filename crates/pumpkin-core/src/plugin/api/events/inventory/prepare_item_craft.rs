use crate::entity::player::Player;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_macros::{Event, cancellable};
use std::sync::Arc;

/// An event that occurs when a recipe is prepared in a crafting matrix.
#[cancellable]
#[derive(Event, Clone)]
pub struct PrepareItemCraftEvent {
    /// The player crafting the item.
    pub player: Arc<Player>,

    /// The recipe ID prepared.
    pub recipe_id: String,

    /// The preview result stack in slot 0. Plugins may replace or clear (`None`) it.
    #[event(extension = "prepare-item-craft-details")]
    pub result: Option<ItemStack>,

    /// Snapshot of the crafting matrix slots (4 slots for 2x2, 9 slots for 3x3).
    #[event(read_only_extension = "prepare-item-craft-details")]
    pub matrix: Vec<Option<ItemStack>>,

    /// Whether this crafting operation is an item-repair recipe.
    #[event(read_only_extension = "prepare-item-craft-details")]
    pub is_repair: bool,
}

impl PrepareItemCraftEvent {
    #[must_use]
    pub const fn new(player: Arc<Player>, recipe_id: String) -> Self {
        Self {
            player,
            recipe_id,
            result: None,
            matrix: Vec::new(),
            is_repair: false,
            cancelled: false,
        }
    }

    #[must_use]
    pub fn with_details(
        mut self,
        result: Option<ItemStack>,
        matrix: Vec<Option<ItemStack>>,
        is_repair: bool,
    ) -> Self {
        self.result = result;
        self.matrix = matrix;
        self.is_repair = is_repair;
        self
    }
}
