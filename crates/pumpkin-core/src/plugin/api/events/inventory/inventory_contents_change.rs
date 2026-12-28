use crate::{entity::player::Player, plugin::api::gui::PluginScreenHandler, server::Server};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_inventory::screen_handler::ScreenHandler;
use pumpkin_macros::Event;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InventoryChangeCause {
    PlayerClick,
    PlayerDrag,
    QuickMove,
    Swap,
    Drop,
    BedrockRequest,
}

/// Slots observed to change during an interaction with a plugin menu.
#[derive(Event, Clone)]
#[event(writeback = "selective")]
pub struct InventoryContentsChangeEvent {
    pub player: Arc<Player>,
    pub view_id: u64,
    pub gui_id: Option<u64>,
    pub cause: InventoryChangeCause,
    /// Changed slots in the plugin inventory, in ascending order.
    pub slots: Vec<u32>,
    /// Previous stacks parallel to `slots`.
    pub old_items: Vec<Option<ItemStack>>,
    /// New stacks parallel to `slots`.
    pub new_items: Vec<Option<ItemStack>>,
}

impl InventoryContentsChangeEvent {
    pub(crate) fn snapshot(server: &Server, handler: &dyn ScreenHandler) -> Option<Vec<ItemStack>> {
        let menu = handler.as_any().downcast_ref::<PluginScreenHandler>()?;
        if !server.plugin_manager.has_handlers::<Self>() {
            return None;
        }
        Some(
            menu.inventory
                .slots
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        )
    }

    pub(crate) fn changes(
        player: &Arc<Player>,
        handler: &dyn ScreenHandler,
        cause: InventoryChangeCause,
        before: Option<Vec<ItemStack>>,
    ) -> Option<Self> {
        let before = before?;
        let menu = handler.as_any().downcast_ref::<PluginScreenHandler>()?;
        let current = menu
            .inventory
            .slots
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut slots = Vec::new();
        let mut old_items = Vec::new();
        let mut new_items = Vec::new();
        for (index, (old, new)) in before.iter().zip(current.iter()).enumerate() {
            if !old.is_same_stack(new) {
                slots.push(index as u32);
                old_items.push((!old.is_empty()).then(|| old.clone()));
                new_items.push((!new.is_empty()).then(|| new.clone()));
            }
        }
        (!slots.is_empty()).then(|| Self {
            player: player.clone(),
            view_id: handler.get_behaviour().view_id,
            gui_id: (menu.gui_id != 0).then_some(menu.gui_id),
            cause,
            slots,
            old_items,
            new_items,
        })
    }

    pub(crate) fn fire(server: &Arc<Server>, event: Self) {
        server.plugin_manager.fire_blocking(server, event);
    }
}
