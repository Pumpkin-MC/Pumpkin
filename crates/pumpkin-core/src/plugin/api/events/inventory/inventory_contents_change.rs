use crate::{entity::player::Player, plugin::api::gui::PluginScreenHandler, server::Server};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_inventory::screen_handler::ScreenHandler;
use pumpkin_macros::Event;
use std::sync::Arc;

/// Slots observed to change during a player interaction with a plugin menu.
/// Direct plugin writes do not trigger this event but can overlap the interaction.
#[derive(Event, Clone)]
#[event(writeback = "selective")]
pub struct InventoryContentsChangeEvent {
    pub player: Arc<Player>,
    pub view_id: u64,
    /// Changed slots in the plugin inventory, in ascending order.
    pub slots: Vec<u32>,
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
        before: Option<Vec<ItemStack>>,
    ) -> Option<Self> {
        let before = before?;
        let menu = handler.as_any().downcast_ref::<PluginScreenHandler>()?;
        let current = menu
            .inventory
            .slots
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let slots: Vec<_> = before
            .iter()
            .zip(current.iter())
            .enumerate()
            .filter(|(_, (old, new))| !old.are_equal(new))
            .map(|(index, _)| index as u32)
            .collect();
        (!slots.is_empty()).then(|| Self {
            player: player.clone(),
            view_id: handler.get_behaviour().view_id,
            slots,
        })
    }
}
