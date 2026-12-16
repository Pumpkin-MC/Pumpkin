use super::AccessorExt;
use crate::RwLockIgnorePoison;

use std::sync::Arc;
use tokio::sync::Mutex;
use wasmtime::component::{Accessor, HasSelf, Resource};

use crate::pumpkin::plugin::{
    gui::{self, Gui},
    item_stack::ItemStack as WitHostItemStack,
    screens::Screen as WitScreen,
};
use crate::state::PluginHostState;
use pumpkin_core::plugin::api::gui::{PluginGui, PluginInventory};
use pumpkin_data::screen::WindowType;

#[must_use]
pub const fn to_wit_screen(window_type: WindowType) -> WitScreen {
    window_type as u32
}

/// The window type `id` names, or a trap for an id the server never handed out.
pub fn from_wit_screen(id: WitScreen) -> wasmtime::Result<WindowType> {
    crate::registry::expect_id(crate::registry::MENU, id, WindowType::from_id(id))
}

impl gui::Host for PluginHostState {}

impl gui::HostGui for PluginHostState {
    fn new(
        &mut self,
        screen: WitScreen,
        title: Resource<crate::pumpkin::plugin::text::TextComponent>,
    ) -> wasmtime::Result<Resource<Gui>> {
        let title = self.take(title)?;
        let window_type = from_wit_screen(screen)?;

        let size = PluginGui::inventory_size(window_type);

        let gui = Arc::new(Mutex::new(PluginGui {
            window_type,
            title,
            inventory: Arc::new(PluginInventory::new(size)),
            allow_grab_items: true,
            allow_put_items: true,
        }));

        self.add(gui)
    }

    fn drop(&mut self, rep: Resource<Gui>) -> wasmtime::Result<()> {
        self.drop(rep)
    }
}

impl gui::HostGuiWithStore<PluginHostState> for HasSelf<PluginHostState> {
    async fn get_inventory(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<Gui>,
    ) -> wasmtime::Result<Resource<crate::pumpkin::plugin::inventory::Inventory>> {
        let inv = {
            let gui_handle = accessor.get_res(&res)?;
            let gui = gui_handle.lock().await;
            gui.inventory.clone()
        };
        accessor.add_res(crate::state::InventoryProvider::Generic(inv))
    }

    async fn set_item(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<Gui>,
        slot: u32,
        item: Resource<WitHostItemStack>,
    ) -> wasmtime::Result<()> {
        let item_stack = accessor.take_res(item)?.lock().await.clone();
        let gui_handle = accessor.get_res(&res)?;
        let gui = gui_handle.lock().await;
        let mut slots = gui.inventory.slots.write_ignore_poison();
        if (slot as usize) < slots.len() {
            slots[slot as usize] = item_stack;
        }
        Ok(())
    }

    async fn get_item(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<Gui>,
        slot: u32,
    ) -> wasmtime::Result<Option<Resource<WitHostItemStack>>> {
        let stack = {
            let gui_handle = accessor.get_res(&res)?;
            let gui = gui_handle.lock().await;
            let slots = gui.inventory.slots.read_ignore_poison();
            if (slot as usize) < slots.len() {
                let stack = &slots[slot as usize];
                if stack.is_empty() {
                    None
                } else {
                    Some(stack.clone())
                }
            } else {
                None
            }
        };

        if let Some(stack) = stack {
            Ok(Some(accessor.add_res(Arc::new(Mutex::new(stack)))?))
        } else {
            Ok(None)
        }
    }

    async fn get_type(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<Gui>,
    ) -> wasmtime::Result<WitScreen> {
        let gui_handle = accessor.get_res(&res)?;
        let gui = gui_handle.lock().await;
        Ok(to_wit_screen(gui.window_type))
    }

    async fn get_title(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<Gui>,
    ) -> wasmtime::Result<Resource<crate::pumpkin::plugin::text::TextComponent>> {
        let title = {
            let gui_handle = accessor.get_res(&res)?;
            let gui = gui_handle.lock().await;
            gui.title.clone()
        };
        accessor
            .add_res(title)
            .map_err(|_| wasmtime::Error::msg("Failed to add text component resource"))
    }

    async fn get_size(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<Gui>,
    ) -> wasmtime::Result<u32> {
        use pumpkin_inventory::Inventory;
        let gui_handle = accessor.get_res(&res)?;
        let gui = gui_handle.lock().await;
        Ok(gui.inventory.size() as u32)
    }

    async fn clear_items(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<Gui>,
    ) -> wasmtime::Result<()> {
        use pumpkin_inventory::Clearable;
        let gui_handle = accessor.get_res(&res)?;
        let gui = gui_handle.lock().await;
        gui.inventory.clear();
        Ok(())
    }

    async fn set_allow_grab_items(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<Gui>,
        allow: bool,
    ) -> wasmtime::Result<()> {
        let gui_handle = accessor.get_res(&res)?;
        let mut gui = gui_handle.lock().await;
        gui.allow_grab_items = allow;
        Ok(())
    }

    async fn get_allow_grab_items(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<Gui>,
    ) -> wasmtime::Result<bool> {
        let gui_handle = accessor.get_res(&res)?;
        let gui = gui_handle.lock().await;
        Ok(gui.allow_grab_items)
    }

    async fn set_allow_put_items(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<Gui>,
        allow: bool,
    ) -> wasmtime::Result<()> {
        let gui_handle = accessor.get_res(&res)?;
        let mut gui = gui_handle.lock().await;
        gui.allow_put_items = allow;
        Ok(())
    }

    async fn get_allow_put_items(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<Gui>,
    ) -> wasmtime::Result<bool> {
        let gui_handle = accessor.get_res(&res)?;
        let gui = gui_handle.lock().await;
        Ok(gui.allow_put_items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_inventory::Inventory;
    use pumpkin_util::text::TextComponent;

    #[test]
    fn nine_slot_gui_keeps_items_in_the_last_slot() {
        let mut state = PluginHostState::new();
        for screen in [
            WindowType::Generic9x1,
            WindowType::Generic3x3,
            WindowType::Crafter3x3,
        ]
        .map(to_wit_screen)
        {
            let title = state
                .add(TextComponent::text("Test GUI"))
                .expect("insert title");
            let resource = gui::HostGui::new(&mut state, screen, title).expect("create GUI");
            let handle = state.get(&resource).expect("get GUI").clone();
            let inventory = handle.blocking_lock().inventory.clone();
            inventory.set_stack(8, ItemStack::new(1, &Item::DIAMOND));

            let stack = inventory.get_stack(8);
            assert_eq!(stack.item, &Item::DIAMOND);
            assert_eq!(stack.item_count, 1);
            inventory.set_stack(9, ItemStack::new(1, &Item::DIAMOND));
            assert!(inventory.get_stack(9).is_empty());
            gui::HostGui::drop(&mut state, resource).expect("drop GUI");
        }
    }
}
