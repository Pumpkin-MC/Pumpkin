use std::sync::Arc;

use pumpkin_data::item_stack::ItemStack;
use pumpkin_macros::{Event, cancellable};
use pumpkin_util::math::vector3::Vector3;

use crate::world::World;

/// An event that occurs when loot is generated.
#[cancellable]
#[derive(Event, Clone)]
pub struct LootGenerateEvent {
    /// Loot table identifier.
    pub loot_table: String,
}

impl LootGenerateEvent {
    #[must_use]
    pub const fn new(loot_table: String) -> Self {
        Self {
            loot_table,
            cancelled: false,
        }
    }
}

/// Fired after loot is generated, so plugins can change or cancel the items before they are placed.
#[cancellable]
#[derive(Event, Clone)]
pub struct LootGenerateItemsEvent {
    pub world: Arc<World>,
    /// Where the loot is generated, such as a chest's center or a fishing bobber.
    pub position: Vector3<f64>,
    /// Loot table identifier.
    pub loot_table: String,
    /// The generated items; a handler may change them.
    pub items: Vec<ItemStack>,
}

impl LootGenerateItemsEvent {
    #[must_use]
    pub const fn new(
        world: Arc<World>,
        position: Vector3<f64>,
        loot_table: String,
        items: Vec<ItemStack>,
    ) -> Self {
        Self {
            world,
            position,
            loot_table,
            items,
            cancelled: false,
        }
    }
}
