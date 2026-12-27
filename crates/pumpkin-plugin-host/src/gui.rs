use pumpkin_core::{
    entity::player::Player as CorePlayer,
    plugin::api::gui::{PluginGui, PluginInventory, PluginScreenHandler},
};
use pumpkin_inventory::screen_handler::{ScreenHandler, SharedScreenHandler, SlotRule};
use pumpkin_inventory::{Clearable, Inventory as _};
use pumpkin_macros::api;
use pumpkin_protocol::java::client::play::COpenScreen;
use std::sync::{Arc, Weak, atomic::Ordering};
use tokio::sync::Mutex;

pub const API_SINCE: &str = "0.1.0";
pub const API_REEXPORTS: &[&str] = &["common.click-type"];

#[api(import = "screens")]
pub type Screen = crate::event_types::Screen;
#[api(import = "text")]
pub type TextComponent = pumpkin_util::text::TextComponent;
#[api(import = "inventory")]
pub type Inventory = crate::inventory::InventoryProvider;
#[api(import = "item-stack")]
pub type ItemStack = crate::item_stack::SharedStack;

#[repr(transparent)]
#[derive(ref_cast::RefCast)]
pub struct Gui(pub Arc<Mutex<PluginGui>>);

#[api(resource, mapped)]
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
            slot_rules: Vec::new(),
            views: Vec::new(),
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
    /// Overrides take and put permissions for one GUI slot on future opens.
    #[api(since = "0.3.0")]
    pub async fn set_slot_rule(&self, slot: u32, take: bool, put: bool) -> bool {
        self.set_rule(
            slot,
            SlotRule {
                take,
                put,
                button: None,
                return_on_close: false,
            },
        )
        .await
    }

    /// Returns the slot's contents to its viewer on close. Use false for a take-only output.
    /// The slot must start empty. A menu with return slots allows one viewer at a time.
    #[api(since = "0.3.0")]
    pub async fn set_return_slot(&self, slot: u32, allow_put: bool) -> bool {
        self.set_rule(
            slot,
            SlotRule {
                take: true,
                put: allow_put,
                button: None,
                return_on_close: true,
            },
        )
        .await
    }

    /// View IDs can be matched against click and close event details.
    #[api(since = "0.3.0")]
    pub async fn view_ids(&self) -> Vec<u64> {
        self.0
            .lock()
            .await
            .views
            .iter()
            .filter_map(|(id, view)| (view.strong_count() != 0).then_some(*id))
            .collect()
    }

    /// Makes the slot read-only and attaches a button ID to click details.
    #[api(since = "0.3.0")]
    pub async fn set_button(&self, slot: u32, button: u32) -> bool {
        self.set_rule(
            slot,
            SlotRule {
                take: false,
                put: false,
                button: Some(button),
                return_on_close: false,
            },
        )
        .await
    }
}

impl Gui {
    async fn set_rule(&self, slot: u32, rule: SlotRule) -> bool {
        let mut gui = self.0.lock().await;
        let size = gui.inventory.size();
        if slot as usize >= size || gui.views.iter().any(|(_, view)| view.strong_count() != 0) {
            return false;
        }
        gui.slot_rules.resize(size, None);
        let old = gui.slot_rules[slot as usize];
        if (rule.return_on_close || old.is_some_and(|r| r.return_on_close))
            && !gui.inventory.get_stack(slot as usize).is_empty()
        {
            return false;
        }
        gui.slot_rules[slot as usize] = Some(rule);
        true
    }
}

#[api(since = "0.3.0")]
pub struct GuiChange {
    pub slot: u32,
    /// None clears the slot.
    pub item: Option<ItemStack>,
}

#[api(since = "0.3.0")]
pub struct ViewSlot {
    /// True for the player's storage or equipment.
    pub player_inventory: bool,
    /// None for synthetic slots without a backing inventory index.
    pub local_slot: Option<u32>,
}

#[derive(Clone)]
pub struct InventoryViewState {
    player: Weak<CorePlayer>,
    id: u64,
}

impl InventoryViewState {
    pub(crate) fn open(
        player: &Arc<CorePlayer>,
        handler: &SharedScreenHandler,
        title: &TextComponent,
    ) -> Result<Self, String> {
        let id = handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_behaviour()
            .view_id;
        if !player.open_handled_screen_direct(handler.clone(), title) {
            return Err("Inventory opening was cancelled".into());
        }
        let current = player
            .current_screen_handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !Arc::ptr_eq(handler, &current) {
            return Err("Inventory view was replaced".into());
        }
        Ok(Self {
            player: Arc::downgrade(player),
            id,
        })
    }

    pub(crate) fn current(player: &Arc<CorePlayer>) -> Option<Self> {
        if player.client.closed() {
            return None;
        }
        let screen = player.current_screen_handler.try_lock().ok()?;
        let id = screen.try_lock().ok()?.get_behaviour().view_id;
        if id == 0 {
            return None;
        }
        Some(Self {
            player: Arc::downgrade(player),
            id,
        })
    }

    fn with_screen<T>(
        &self,
        f: impl FnOnce(&Arc<CorePlayer>, &mut dyn ScreenHandler) -> T,
    ) -> Option<T> {
        let player = self.player.upgrade()?;
        if player.client.closed() {
            return None;
        }
        // Some inventory events are fired inside a handler. Never wait on its own lock.
        let screen = player.current_screen_handler.try_lock().ok()?;
        let mut handler = screen.try_lock().ok()?;
        (handler.get_behaviour().view_id == self.id).then(|| f(&player, &mut *handler))
    }
}

#[repr(transparent)]
#[derive(ref_cast::RefCast)]
pub struct InventoryView(pub InventoryViewState);

impl<'a> From<&'a InventoryViewState> for &'a InventoryView {
    fn from(state: &'a InventoryViewState) -> Self {
        ref_cast::RefCast::ref_cast(state)
    }
}

#[api(resource, mapped)]
impl InventoryView {
    /// Identifies this session even if the client reuses a window ID.
    #[must_use]
    #[api(since = "0.3.0")]
    pub const fn id(&self) -> u64 {
        self.0.id
    }

    /// False when the player left, switched views or the handler is busy.
    #[must_use]
    #[api(since = "0.3.0")]
    pub fn is_current(&self) -> bool {
        self.0.with_screen(|_, _| ()).is_some()
    }

    /// Client synchronization counter. This wraps and is not a storage version.
    #[must_use]
    #[api(since = "0.3.0")]
    pub fn revision(&self) -> Option<u32> {
        self.0
            .with_screen(|_, h| h.get_behaviour().revision.load(Ordering::Relaxed))
    }

    #[must_use]
    #[api(since = "0.3.0")]
    pub fn screen(&self) -> Option<Screen> {
        self.0.with_screen(|_, h| h.window_type()).flatten()
    }

    #[must_use]
    #[api(since = "0.3.0")]
    pub fn slot_count(&self) -> Option<u32> {
        self.0
            .with_screen(|_, h| h.get_behaviour().slots.len() as u32)
    }

    /// Resolves a raw menu slot using its actual backing inventory.
    #[must_use]
    #[api(since = "0.3.0")]
    pub fn resolve_slot(&self, raw_slot: u32) -> Option<ViewSlot> {
        self.0
            .with_screen(|_, h| {
                let slot = h.get_behaviour().slots.get(raw_slot as usize)?;
                let (player_inventory, local_slot) =
                    pumpkin_core::plugin::api::gui::slot_binding(h, slot.as_ref());
                Some(ViewSlot {
                    player_inventory,
                    local_slot,
                })
            })
            .flatten()
    }

    /// The upper inventory for plugin menus or containers backed by one inventory.
    /// Plugin menu handles expire on close. Use the GUI inventory for persistent access.
    #[must_use]
    #[api(since = "0.3.0")]
    pub fn top(&self) -> Option<Inventory> {
        self.0
            .with_screen(|player, h| {
                if let Some(gui) = h.as_any().downcast_ref::<PluginScreenHandler>() {
                    return Some(Inventory::Generic(gui.view_inventory()?));
                }
                // Workstation result slots require their handler's consumption and cost checks.
                let container = h.as_any().downcast_ref::<pumpkin_inventory::generic_container_screen_handler::GenericContainerScreenHandler>()?;
                let first = container.inventory.clone();
                let ender: Arc<dyn pumpkin_inventory::Inventory> =
                    player.ender_chest_inventory().clone();
                if Arc::ptr_eq(&first, &ender) {
                    Some(Inventory::PlayerEnderChest(player.clone()))
                } else {
                    Some(Inventory::Generic(first))
                }
            })
            .flatten()
    }

    /// The player's main inventory, including the hotbar.
    #[must_use]
    #[api(since = "0.3.0")]
    pub fn bottom(&self) -> Option<Inventory> {
        self.0
            .with_screen(|player, _| Inventory::PlayerMain(player.clone()))
    }

    #[must_use]
    #[api(since = "0.3.0")]
    pub fn item(&self, raw_slot: u32) -> Option<ItemStack> {
        self.0
            .with_screen(|_, h| {
                let stack = h
                    .get_behaviour()
                    .slots
                    .get(raw_slot as usize)?
                    .get_cloned_stack();
                (!stack.is_empty()).then(|| Arc::new(Mutex::new(stack)))
            })
            .flatten()
    }

    #[must_use]
    #[api(since = "0.3.0")]
    pub fn cursor(&self) -> Option<ItemStack> {
        self.0
            .with_screen(|_, h| {
                let stack = h.get_behaviour().cursor_stack.try_lock().ok()?;
                (!stack.is_empty()).then(|| Arc::new(Mutex::new(stack.clone())))
            })
            .flatten()
    }

    /// Updates locked icons for this viewer only. Rejects duplicate, interactive or invalid slots.
    #[api(since = "0.3.0")]
    pub async fn patch(&self, changes: Vec<GuiChange>) -> bool {
        if self
            .0
            .with_screen(|_, handler| handler.get_behaviour().container_slots)
            .is_none_or(|size| changes.len() > size)
        {
            return false;
        }
        let mut items = Vec::with_capacity(changes.len());
        for change in changes {
            let stack = match change.item {
                Some(item) => item.lock().await.clone(),
                None => pumpkin_data::item_stack::ItemStack::EMPTY.clone(),
            };
            items.push((change.slot as usize, stack));
        }
        items.sort_unstable_by_key(|(index, _)| *index);
        if items.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return false;
        }
        self.0
            .with_screen(|_, handler| {
                handler
                    .as_any_mut()
                    .downcast_mut::<PluginScreenHandler>()
                    .is_some_and(|gui| gui.patch_display(items))
            })
            .unwrap_or(false)
    }

    /// Retitles a Java plugin menu without replacing the session or cursor.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The guest transfers its title handle"
    )]
    #[api(since = "0.3.0")]
    #[must_use]
    pub fn set_title(&self, title: TextComponent) -> bool {
        self.0
            .with_screen(|player, h| {
                if player.client.java().is_none() || !h.as_any().is::<PluginScreenHandler>() {
                    return false;
                }
                let Some(screen) = h.window_type() else {
                    return false;
                };
                player.try_send_client_packet(&COpenScreen::new(
                    h.sync_id().into(),
                    (screen as i32).into(),
                    &title,
                ));
                h.sync_state();
                true
            })
            .unwrap_or(false)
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
