//! Plugin inventory and container management utilities.
//!
//! This module provides a unified API for inspecting, modifying, and interacting
//! with player inventories, ender chests, custom GUIs, and container block entities.
//!
//! # Examples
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
//!         // Match menu.id() against gui_id and button_id in inventory_click_details().
//!         let _ = (menu.id(), view.id());
//!     }
//! }
//! ```

use crate::ItemStack;
pub use crate::wit::pumpkin::plugin::{
    event::{
        InventoryAction, InventoryChangeCause, InventoryCloseReason, InventoryDragType,
        InventoryTarget,
    },
    gui::{
        DisplayItem, DisplayPatch, Gui, InventoryView, SlotAccess, SlotDisplayPatch, SlotPolicy,
        ViewError, ViewSlot,
    },
    inventory::{Inventory, InventoryTransfer, PlayerInventory, SlotChange, TransactionError},
    player::{MerchantOffer, Workstation},
};

impl MerchantOffer {
    /// Creates a trade offer with standard defaults (`max_uses = 16`, `reward_exp = true`).
    #[must_use]
    pub const fn new(cost_a: ItemStack, output: ItemStack) -> Self {
        Self {
            cost_a,
            cost_b: None,
            output,
            max_uses: 16,
            uses: 0,
            xp: 0,
            price_multiplier: 0.0,
            demand: 0,
            special_price_diff: 0,
            reward_exp: true,
        }
    }

    /// Sets the optional secondary payment item.
    #[must_use]
    pub fn cost_b(mut self, cost_b: ItemStack) -> Self {
        self.cost_b = Some(cost_b);
        self
    }

    /// Sets the maximum number of uses before the offer is out of stock.
    #[must_use]
    pub const fn max_uses(mut self, max_uses: u32) -> Self {
        self.max_uses = max_uses;
        self
    }

    /// Sets the initial use count.
    #[must_use]
    pub const fn uses(mut self, uses: u32) -> Self {
        self.uses = uses;
        self
    }

    /// Sets the merchant XP awarded per trade.
    #[must_use]
    pub const fn xp(mut self, xp: u32) -> Self {
        self.xp = xp;
        self
    }

    /// Sets the demand price multiplier.
    #[must_use]
    pub const fn price_multiplier(mut self, price_multiplier: f32) -> Self {
        self.price_multiplier = price_multiplier;
        self
    }

    /// Sets the current demand modifier.
    #[must_use]
    pub const fn demand(mut self, demand: i32) -> Self {
        self.demand = demand;
        self
    }

    /// Sets the special price adjustment (discounts or markups).
    #[must_use]
    pub const fn special_price_diff(mut self, special_price_diff: i32) -> Self {
        self.special_price_diff = special_price_diff;
        self
    }

    /// Sets whether completing this trade awards player experience.
    #[must_use]
    pub const fn reward_exp(mut self, reward_exp: bool) -> Self {
        self.reward_exp = reward_exp;
        self
    }
}

impl Gui {
    /// Locks all slots without individual policy overrides for future viewers.
    pub async fn lock(&self) {
        self.set_allow_grab_items(false).await;
        self.set_allow_put_items(false).await;
    }

    /// Places a read-only icon and routes clicks by ID.
    /// Fails for invalid slots and menus with active viewers.
    pub async fn button(&self, slot: u32, id: u32, icon: ItemStack) -> bool {
        if !self.set_slot_policy(slot, SlotPolicy::Button(id)).await {
            return false;
        }
        self.set_item(slot, icon).await;
        true
    }

    /// Places a read-only decorative icon with no button ID.
    /// Fails for invalid slots and menus with active viewers.
    pub async fn locked_icon(&self, slot: u32, icon: ItemStack) -> bool {
        if !self.set_slot_policy(slot, SlotPolicy::Locked).await {
            return false;
        }
        self.set_item(slot, icon).await;
        true
    }

    /// Marks an empty slot as a temporary player deposit/output slot returned on close.
    pub async fn return_slot(&self, slot: u32, allow_put: bool) -> bool {
        self.set_slot_policy(slot, SlotPolicy::ReturnSlot(allow_put))
            .await
    }

    /// Configures explicit take and put permissions for one slot on future opens.
    pub async fn interactive_slot(&self, slot: u32, take: bool, put: bool) -> bool {
        self.set_slot_policy(slot, SlotPolicy::Interactive(SlotAccess { take, put }))
            .await
    }
}

impl InventoryView {
    /// Replaces a page of locked slots in a single update, clearing unused slots on the last page.
    /// Each entry supplies the displayed item and an optional per-viewer button ID.
    ///
    /// # Errors
    /// Returns [`ViewError`] if the view is closed, busy, unsupported, or any slot is interactive or out of range.
    pub async fn set_page(
        &self,
        slots: std::ops::Range<u32>,
        items: impl IntoIterator<Item = (ItemStack, Option<u32>)>,
    ) -> Result<(), ViewError> {
        if !self.is_current() {
            return Err(ViewError::Closed);
        }
        if slots.is_empty() {
            return Err(ViewError::InvalidSlot);
        }
        let top = if let Some(top) = self.top() {
            top
        } else {
            // Probe the host to distinguish Closed, Busy, and Unsupported without allocating.
            self.patch_display(Vec::new()).await?;
            self.top().ok_or(ViewError::Busy)?
        };
        if slots.end > top.get_size() {
            return Err(if self.is_current() {
                ViewError::InvalidSlot
            } else {
                ViewError::Closed
            });
        }
        let mut items = items.into_iter();
        let changes = slots
            .map(|slot| {
                let (item, button) = match items.next() {
                    Some((item, button)) => (Some(item), button),
                    None => (None, None),
                };
                SlotDisplayPatch {
                    slot,
                    patch: DisplayPatch::Show(DisplayItem { item, button }),
                }
            })
            .collect();
        self.patch_display(changes).await
    }

    /// Resets patched locked slots back to the shared GUI storage and base policy.
    ///
    /// # Errors
    /// Returns [`ViewError`] if the view is closed, busy, unsupported, or any slot is invalid.
    pub async fn reset_slots(&self, slots: impl IntoIterator<Item = u32>) -> Result<(), ViewError> {
        let changes = slots
            .into_iter()
            .map(|slot| SlotDisplayPatch {
                slot,
                patch: DisplayPatch::Reset,
            })
            .collect();
        self.patch_display(changes).await
    }
}

/// Builder for checked single-inventory or two-inventory atomic slot edits.
#[derive(Default)]
pub struct SlotEditBatch {
    changes: Vec<SlotChange>,
}

impl SlotEditBatch {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            changes: Vec::new(),
        }
    }

    /// Expects `expected` in `slot` and replaces it with `replacement`.
    #[must_use]
    pub fn replace(
        mut self,
        slot: u32,
        expected: Option<ItemStack>,
        replacement: Option<ItemStack>,
    ) -> Self {
        self.changes.push(SlotChange {
            slot,
            expected,
            replacement,
        });
        self
    }

    /// Consumes the builder into raw [`SlotChange`] entries.
    #[must_use]
    pub fn build(self) -> Vec<SlotChange> {
        self.changes
    }

    /// Atomically applies all changes to `inventory`.
    ///
    /// # Errors
    /// Returns [`TransactionError`] without mutating any slot if validation fails.
    pub async fn commit(self, inventory: &Inventory) -> Result<(), TransactionError> {
        inventory.apply_checked(self.changes).await
    }
}
