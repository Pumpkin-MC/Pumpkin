//! Plugin inventory and container management utilities.
//!
//! This module provides a unified API for inspecting, modifying, and interacting
//! with player inventories, ender chests, custom GUIs, and container block entities.
//!
//! # Examples
//!
//! ## Inspecting and Modifying a Player's Inventory
//! ```rust,ignore
//! use pumpkin_plugin_api::{Player, ItemStack};
//!
//! async fn equip_player(player: &Player) {
//!     let inv = player.get_inventory();
//!     inv.set_helmet(Some(ItemStack::new("minecraft:diamond_helmet", 1))).await;
//!     inv.set_boots(Some(ItemStack::new("minecraft:diamond_boots", 1))).await;
//!
//!     let storage = inv.as_inventory();
//!     storage.set_item(0, Some(ItemStack::new("minecraft:diamond_sword", 1))).await;
//! }
//! ```
//!
//! ## Showing a shop
//! ```rust,no_run
//! use pumpkin_plugin_api::{Gui, ItemStack, Player, Screen, TextComponent};
//!
//! async fn shop(player: &Player, title: TextComponent, icon: ItemStack) {
//!     let menu = Gui::new(Screen::Generic9x3, title);
//!     menu.lock().await;
//!     menu.button(13, 1, icon).await;
//!     if let Some(view) = player.try_open_gui(&menu).await {
//!         // Match view.id() and button_id in inventory_click_details().
//!         let _ = view.id();
//!     }
//! }
//! ```

use crate::ItemStack;
pub use crate::wit::pumpkin::plugin::{
    event::{InventoryAction, InventoryCloseReason, InventoryTarget},
    gui::{Gui, GuiChange, InventoryView, ViewSlot},
    inventory::{Inventory, InventoryTransfer, PlayerInventory, SlotChange, TransactionError},
};

impl Gui {
    /// Locks all slots without individual permission overrides for future viewers.
    pub async fn lock(&self) {
        self.set_allow_grab_items(false).await;
        self.set_allow_put_items(false).await;
    }

    /// Places a read-only icon and routes clicks by ID. Fails for invalid slots and menus with active viewers.
    pub async fn button(&self, slot: u32, id: u32, icon: ItemStack) -> bool {
        if !self.set_button(slot, id).await {
            return false;
        }
        self.set_item(slot, icon).await;
        true
    }
}

impl InventoryView {
    /// Replaces a page in a single update, clearing unused slots on the last page.
    pub async fn set_page(
        &self,
        slots: std::ops::Range<u32>,
        items: impl IntoIterator<Item = ItemStack>,
    ) -> bool {
        if slots.is_empty() || self.slot_count().is_none_or(|count| slots.end > count) {
            return false;
        }
        let mut items = items.into_iter();
        let changes = slots
            .map(|slot| GuiChange {
                slot,
                item: items.next(),
            })
            .collect();
        self.patch(changes).await
    }
}
