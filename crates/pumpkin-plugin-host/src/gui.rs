use pumpkin_core::plugin::api::gui::{PluginGui, PluginInventory};
use pumpkin_inventory::{Clearable, Inventory as _};
use pumpkin_macros::api;
use std::sync::Arc;
use tokio::sync::Mutex;

pub const API_SINCE: &str = "0.1.0";
pub const API_REEXPORTS: &[&str] = &["common.click-type"];

#[api(import = "screens", name = "screen")]
pub type Screen = crate::event_types::Screen;
#[api(resource = "text")]
pub type TextComponent = pumpkin_util::text::TextComponent;
#[api(resource = "inventory")]
pub type Inventory = crate::inventory::InventoryProvider;
#[api(resource = "item-stack")]
pub type ItemStack = crate::item_stack::SharedStack;

#[repr(transparent)]
#[derive(ref_cast::RefCast)]
pub struct Gui(pub Arc<Mutex<PluginGui>>);

#[api(resource = "gui", mapped)]
impl Gui {
    #[api(constructor)]
    #[must_use]
    pub fn new(r#type: Screen, title: TextComponent) -> Self {
        let size = PluginGui::inventory_size(r#type);
        Self(Arc::new(Mutex::new(PluginGui {
            window_type: r#type,
            title,
            inventory: Arc::new(PluginInventory::new(size)),
            allow_grab_items: true,
            allow_put_items: true,
        })))
    }

    /// Returns the underlying inventory handle for this GUI.
    pub async fn get_inventory(&self) -> Inventory {
        Inventory::Generic(self.0.lock().await.inventory.clone())
    }

    pub async fn set_item(&self, slot: u32, item: ItemStack) {
        let item_stack = item.lock().await.clone();
        self.0
            .lock()
            .await
            .inventory
            .set_stack(slot as usize, item_stack);
    }

    pub async fn get_item(&self, slot: u32) -> Option<ItemStack> {
        let stack = self.0.lock().await.inventory.get_stack(slot as usize);
        (!stack.is_empty()).then(|| Arc::new(Mutex::new(stack)))
    }

    /// Returns the type of this GUI.
    pub async fn get_type(&self) -> Screen {
        self.0.lock().await.window_type
    }

    /// Returns the title of this GUI.
    pub async fn get_title(&self) -> TextComponent {
        self.0.lock().await.title.clone()
    }

    /// Returns the number of slots in this GUI.
    pub async fn get_size(&self) -> u32 {
        self.0.lock().await.inventory.size() as u32
    }

    /// Clears all items from the GUI.
    pub async fn clear_items(&self) {
        self.0.lock().await.inventory.clear();
    }

    /// Sets whether players can grab items out of the inventory.
    pub async fn set_allow_grab_items(&self, allow: bool) {
        self.0.lock().await.allow_grab_items = allow;
    }

    /// Returns whether players can grab items out of the inventory.
    pub async fn get_allow_grab_items(&self) -> bool {
        self.0.lock().await.allow_grab_items
    }

    /// Sets whether players can put items into the inventory from their own.
    pub async fn set_allow_put_items(&self, allow: bool) {
        self.0.lock().await.allow_put_items = allow;
    }

    /// Returns whether players can put items into the inventory from their own.
    pub async fn get_allow_put_items(&self) -> bool {
        self.0.lock().await.allow_put_items
    }
}

#[cfg(test)]
mod tests {
    use super::{Gui, Screen};
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_inventory::Inventory;
    use pumpkin_util::text::TextComponent;

    #[test]
    fn nine_slot_gui_keeps_items_in_the_last_slot() {
        for screen in [Screen::Generic9x1, Screen::Generic3x3, Screen::Crafter3x3] {
            let gui = Gui::new(screen, TextComponent::text("Test GUI"));
            let inventory = gui.0.blocking_lock().inventory.clone();
            inventory.set_stack(8, ItemStack::new(1, &Item::DIAMOND));

            let stack = inventory.get_stack(8);
            assert_eq!(stack.item, &Item::DIAMOND);
            assert_eq!(stack.item_count, 1);
            inventory.set_stack(9, ItemStack::new(1, &Item::DIAMOND));
            assert!(inventory.get_stack(9).is_empty());
        }
    }
}
