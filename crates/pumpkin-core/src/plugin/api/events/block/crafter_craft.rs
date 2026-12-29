use pumpkin_data::item_stack::ItemStack;
use pumpkin_macros::{Event, cancellable};
use pumpkin_util::math::position::BlockPos;
use std::sync::Arc;

use crate::world::World;

/// An event that occurs when an automated crafter crafts an item.
#[cancellable]
#[derive(Event, Clone)]
#[event(writeback = "selective")]
pub struct CrafterCraftEvent {
    pub block_pos: BlockPos,
    pub world: Arc<World>,
    pub result: ItemStack,
    /// Optional recipe identifier for the crafted recipe.
    #[event(read_only_extension = "crafter-craft-details")]
    pub recipe_id: Option<String>,
    /// Writable crafted output item stack. Setting to `None` prevents dispensing.
    #[event(writable_extension = "crafter-craft-details")]
    pub output: Option<ItemStack>,
}

impl CrafterCraftEvent {
    #[must_use]
    pub fn new(block_pos: BlockPos, world: Arc<World>, result: ItemStack) -> Self {
        let output = (!result.is_empty()).then(|| result.clone());
        Self {
            block_pos,
            world,
            result,
            recipe_id: None,
            output,
            cancelled: false,
        }
    }
}
