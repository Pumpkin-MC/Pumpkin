use pumpkin_core::{
    entity::player::Player as CorePlayer,
    plugin::api::gui::{
        DisplayPatchError, DisplaySlotPatch, PluginGui, PluginInventory, PluginScreenHandler,
    },
};
use pumpkin_inventory::screen_handler::{
    InventoryPlayer, ScreenHandler, SharedScreenHandler, SlotRule,
};
use pumpkin_inventory::{Clearable, Inventory as _};
use pumpkin_macros::api;
use pumpkin_protocol::{
    codec::item_stack_seralizer::ItemStackSerializer,
    java::client::play::{COpenScreen, CSetContainerProperty, CSetCursorItem},
};
use std::sync::{Arc, Weak, atomic::Ordering};
use tokio::sync::Mutex;

pub const API_SINCE: &str = "0.1.0";
pub const API_REEXPORTS: &[&str] = &["common.click-type"];

#[api(import = "common")]
pub type BlockPos = pumpkin_util::math::position::BlockPos;
#[api(import = "screens")]
pub type Screen = crate::event_types::Screen;
#[api(import = "text")]
pub type TextComponent = pumpkin_util::text::TextComponent;
#[api(import = "inventory")]
pub type Inventory = crate::inventory::InventoryProvider;
#[api(import = "item-stack")]
pub type ItemStack = crate::item_stack::SharedStack;
#[api(import = "uuid")]
pub type Uuid = uuid::Uuid;

pub struct PluginGuiHandle {
    pub id: u64,
    pub inner: Mutex<PluginGui>,
}

#[repr(transparent)]
#[derive(ref_cast::RefCast)]
pub struct Gui(pub Arc<PluginGuiHandle>);

impl<'a> From<&'a Arc<PluginGuiHandle>> for &'a Gui {
    fn from(handle: &'a Arc<PluginGuiHandle>) -> Self {
        ref_cast::RefCast::ref_cast(handle)
    }
}

/// Take and put permissions for an interactive GUI slot.
#[api(since = "0.3.0")]
pub struct SlotAccess {
    pub take: bool,
    pub put: bool,
}

/// Per-slot policy for a plugin-owned GUI slot.
#[api(since = "0.3.0")]
pub enum SlotPolicy {
    /// Inherit the GUI's default grab and put flags.
    Inherit,
    /// Read-only display slot (no take, no put, no button ID).
    Locked,
    /// Read-only display slot that attaches a plugin-defined button ID to click details.
    Button(u32),
    /// Interactive slot with explicit take and put permissions.
    Interactive(SlotAccess),
    /// Temporary deposit/output slot returned to its viewer on close.
    /// The slot must start empty and restricts the menu to one viewer at a time.
    /// Pass true to allow depositing, or false for a take-only output slot.
    ReturnSlot(bool),
}

/// Per-viewer override for a locked GUI slot.
#[api(since = "0.3.0")]
pub struct DisplayItem {
    /// None renders an empty slot.
    pub item: Option<ItemStack>,
    /// Optional per-viewer button ID override.
    pub button: Option<u32>,
}

/// Display patch operation for a locked GUI slot.
#[api(since = "0.3.0")]
pub enum DisplayPatch {
    /// Show a viewer-private icon and optional button ID.
    Show(DisplayItem),
    /// Restore the shared GUI slot contents and base slot policy.
    Reset,
}

#[api(since = "0.3.0")]
pub struct SlotDisplayPatch {
    pub slot: u32,
    pub patch: DisplayPatch,
}

/// Error returned by checked `InventoryView` mutations.
#[api(since = "0.3.0")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewError {
    Closed,
    Busy,
    Unsupported,
    InvalidSlot,
    InteractiveSlot,
    DuplicateSlot,
}

#[api(resource, mapped)]
impl Gui {
    #[api(constructor)]
    #[must_use]
    pub fn new(r#type: Screen, title: TextComponent) -> Self {
        let id = PluginGui::next_id();
        let size = PluginGui::inventory_size(r#type);
        Self(Arc::new(PluginGuiHandle {
            id,
            inner: Mutex::new(PluginGui {
                id,
                window_type: r#type,
                title,
                inventory: Arc::new(PluginInventory::new(size)),
                allow_grab_items: true,
                allow_put_items: true,
                slot_rules: Vec::new(),
                views: Vec::new(),
            }),
        }))
    }

    /// Stable ID identifying this shared GUI across all viewers and events.
    #[api(since = "0.3.0")]
    #[must_use]
    pub fn id(&self) -> u64 {
        self.0.id
    }

    /// Returns the underlying inventory handle for this GUI.
    pub async fn get_inventory(&self) -> Inventory {
        Inventory::Generic(self.0.inner.lock().await.inventory.clone())
    }

    pub async fn set_item(&self, slot: u32, item: ItemStack) {
        let item_stack = item.lock().await.clone();
        self.0
            .inner
            .lock()
            .await
            .inventory
            .set_stack(slot as usize, item_stack);
    }

    pub async fn get_item(&self, slot: u32) -> Option<ItemStack> {
        let stack = self.0.inner.lock().await.inventory.get_stack(slot as usize);
        (!stack.is_empty()).then(|| Arc::new(Mutex::new(stack)))
    }

    /// Clears a single slot in this GUI.
    #[api(since = "0.3.0")]
    pub async fn clear_slot(&self, slot: u32) {
        self.0.inner.lock().await.inventory.set_stack(
            slot as usize,
            pumpkin_data::item_stack::ItemStack::EMPTY.clone(),
        );
    }

    /// Returns the type of this GUI.
    pub async fn get_type(&self) -> Screen {
        self.0.inner.lock().await.window_type
    }

    /// Returns the title of this GUI.
    pub async fn get_title(&self) -> TextComponent {
        self.0.inner.lock().await.title.clone()
    }

    /// Returns the number of slots in this GUI.
    pub async fn get_size(&self) -> u32 {
        self.0.inner.lock().await.inventory.size() as u32
    }

    /// Clears all items from the GUI.
    pub async fn clear_items(&self) {
        self.0.inner.lock().await.inventory.clear();
    }

    /// Sets whether players can grab items out of the inventory.
    pub async fn set_allow_grab_items(&self, allow: bool) {
        self.0.inner.lock().await.allow_grab_items = allow;
    }

    /// Returns whether players can grab items out of the inventory.
    pub async fn get_allow_grab_items(&self) -> bool {
        self.0.inner.lock().await.allow_grab_items
    }

    /// Sets whether players can put items into the inventory from their own.
    pub async fn set_allow_put_items(&self, allow: bool) {
        self.0.inner.lock().await.allow_put_items = allow;
    }

    /// Returns whether players can put items into the inventory from their own.
    pub async fn get_allow_put_items(&self) -> bool {
        self.0.inner.lock().await.allow_put_items
    }

    /// Sets the slot policy for one GUI slot on future opens.
    /// Fails if the slot is out of bounds, a return slot is non-empty, or any viewer has the GUI open.
    #[api(since = "0.3.0")]
    pub async fn set_slot_policy(&self, slot: u32, policy: SlotPolicy) -> bool {
        let rule = match policy {
            SlotPolicy::Inherit => None,
            SlotPolicy::Locked => Some(SlotRule {
                take: false,
                put: false,
                button: None,
                return_on_close: false,
            }),
            SlotPolicy::Button(button) => Some(SlotRule {
                take: false,
                put: false,
                button: Some(button),
                return_on_close: false,
            }),
            SlotPolicy::Interactive(access) => Some(SlotRule {
                take: access.take,
                put: access.put,
                button: None,
                return_on_close: false,
            }),
            SlotPolicy::ReturnSlot(allow_put) => Some(SlotRule {
                take: true,
                put: allow_put,
                button: None,
                return_on_close: true,
            }),
        };
        let mut gui = self.0.inner.lock().await;
        let size = gui.inventory.size();
        if slot as usize >= size
            || gui
                .views
                .iter()
                .any(|(_, _, view)| view.strong_count() != 0)
        {
            return false;
        }
        gui.slot_rules.resize(size, None);
        let old = gui.slot_rules[slot as usize];
        let wants_return = rule.is_some_and(|r| r.return_on_close);
        let was_return = old.is_some_and(|r| r.return_on_close);
        if (wants_return || was_return) && !gui.inventory.get_stack(slot as usize).is_empty() {
            return false;
        }
        gui.slot_rules[slot as usize] = rule;
        true
    }

    /// Returns active open views for this GUI.
    #[api(since = "0.3.0")]
    pub async fn views(&self) -> Vec<InventoryView> {
        let mut gui = self.0.inner.lock().await;
        gui.views.retain(|(_, _, view)| view.strong_count() != 0);
        gui.views
            .iter()
            .filter_map(|(id, player, _)| {
                let p = player.upgrade()?;
                (p.active_view_id() == *id).then(|| {
                    InventoryView(InventoryViewState {
                        player: player.clone(),
                        id: *id,
                    })
                })
            })
            .collect()
    }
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
        if !player.open_handled_screen_direct(handler, title) {
            return Err("Inventory opening was cancelled".into());
        }
        if player.active_view_id() != id {
            return Err("Inventory view was replaced".into());
        }
        Ok(Self {
            player: Arc::downgrade(player),
            id,
        })
    }

    pub(crate) fn open_checked(
        player: &Arc<CorePlayer>,
        handler: &SharedScreenHandler,
        title: &TextComponent,
    ) -> Result<Self, ViewError> {
        if player.client.closed() {
            return Err(ViewError::Closed);
        }
        Self::open(player, handler, title).map_err(|_| ViewError::Closed)
    }

    pub(crate) fn open_virtual_workstation_checked(
        player: &Arc<CorePlayer>,
        handler: &SharedScreenHandler,
        title: &TextComponent,
        virtual_block: &'static pumpkin_data::Block,
    ) -> Result<Self, ViewError> {
        if player.client.closed() {
            return Err(ViewError::Closed);
        }
        let id = handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_behaviour()
            .view_id;
        if !player.open_virtual_workstation_screen(handler, title, virtual_block) {
            return Err(ViewError::Closed);
        }
        if player.active_view_id() != id {
            return Err(ViewError::Closed);
        }
        Ok(Self {
            player: Arc::downgrade(player),
            id,
        })
    }

    pub(crate) fn current(player: &Arc<CorePlayer>) -> Option<Self> {
        let id = player.active_view_id();
        (id != 0).then(|| Self {
            player: Arc::downgrade(player),
            id,
        })
    }

    fn with_screen_checked<T>(
        &self,
        f: impl FnOnce(&Arc<CorePlayer>, &mut dyn ScreenHandler) -> T,
    ) -> Result<T, ViewError> {
        let player = self.player.upgrade().ok_or(ViewError::Closed)?;
        if player.active_view_id() != self.id {
            return Err(ViewError::Closed);
        }
        let screen = match player.current_screen_handler.try_lock() {
            Ok(guard) => guard.clone(),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner().clone(),
            Err(std::sync::TryLockError::WouldBlock) => return Err(ViewError::Busy),
        };
        let mut handler = match screen.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return Err(ViewError::Busy),
        };
        if handler.get_behaviour().view_id != self.id {
            return Err(ViewError::Closed);
        }
        Ok(f(&player, &mut *handler))
    }

    fn with_screen<T>(
        &self,
        f: impl FnOnce(&Arc<CorePlayer>, &mut dyn ScreenHandler) -> T,
    ) -> Option<T> {
        self.with_screen_checked(f).ok()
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

    /// Returns the shared plugin GUI ID when this view was opened from a `Gui`.
    #[must_use]
    #[api(since = "0.3.0")]
    pub fn gui_id(&self) -> Option<u64> {
        self.0
            .with_screen(|_, h| {
                h.as_any()
                    .downcast_ref::<PluginScreenHandler>()
                    .map(|gui| gui.gui_id)
                    .filter(|&id| id != 0)
            })
            .flatten()
    }

    /// False when the player disconnected or switched to another view.
    #[must_use]
    #[api(since = "0.3.0")]
    pub fn is_current(&self) -> bool {
        self.0
            .player
            .upgrade()
            .is_some_and(|player| player.active_view_id() == self.0.id)
    }

    /// UUID of the player viewing this screen, if the view is still current.
    #[must_use]
    #[api(since = "0.3.0")]
    pub fn viewer_uuid(&self) -> Option<Uuid> {
        let player = self.0.player.upgrade()?;
        (player.active_view_id() == self.0.id).then_some(player.gameprofile.id)
    }

    /// Current display title of the open screen, if available.
    #[must_use]
    #[api(since = "0.3.0")]
    pub fn title(&self) -> Option<TextComponent> {
        self.0
            .with_screen(|player, _| player.current_screen_title())
            .flatten()
    }

    /// World block position that backs this open container screen, if any.
    #[must_use]
    #[api(since = "0.3.0")]
    pub fn block_pos(&self) -> Option<BlockPos> {
        self.0
            .with_screen(|player, _| player.open_container_pos.load())
            .flatten()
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

    /// The upper backing inventory for plugin menus and storage/workstation containers.
    /// Plugin menu handles expire on close. Use the GUI inventory for persistent access.
    #[must_use]
    #[api(since = "0.3.0")]
    pub fn top(&self) -> Option<Inventory> {
        self.0
            .with_screen(|player, h| {
                if let Some(gui) = h.as_any().downcast_ref::<PluginScreenHandler>() {
                    return Some(Inventory::Generic(gui.view_inventory()?));
                }
                if let Some(container) = h
                    .as_any()
                    .downcast_ref::<pumpkin_inventory::generic_container_screen_handler::GenericContainerScreenHandler>()
                {
                    let first = container.inventory.clone();
                    let ender: Arc<dyn pumpkin_inventory::Inventory> =
                        player.ender_chest_inventory().clone();
                    return if Arc::ptr_eq(&first, &ender) {
                        Some(Inventory::PlayerEnderChest(player.clone()))
                    } else {
                        Some(Inventory::Generic(first))
                    };
                }
                if let Some(furnace) = h
                    .as_any()
                    .downcast_ref::<pumpkin_inventory::furnace_like::furnace_like_screen_handler::FurnaceLikeScreenHandler>()
                {
                    return Some(Inventory::Generic(furnace.inventory.clone()));
                }
                if let Some(brewing) = h
                    .as_any()
                    .downcast_ref::<pumpkin_inventory::brewing::brewing_screen_handler::BrewingScreenHandler>()
                {
                    return Some(Inventory::Generic(brewing.inventory.clone()));
                }
                if let Some(crafter) = h
                    .as_any()
                    .downcast_ref::<pumpkin_inventory::crafter_screen_handler::CrafterScreenHandler>()
                {
                    let inv: Arc<dyn pumpkin_inventory::Inventory> = crafter.container.clone();
                    return Some(Inventory::Generic(inv));
                }
                if let Some(mount) = h
                    .as_any()
                    .downcast_ref::<pumpkin_inventory::mount_screen_handler::MountScreenHandler>()
                {
                    return Some(Inventory::Generic(mount.mount_inventory.clone()));
                }
                if let Some(nautilus) = h
                    .as_any()
                    .downcast_ref::<pumpkin_inventory::mount_screen_handler::NautilusInventoryScreenHandler>()
                {
                    return Some(Inventory::Generic(nautilus.mount_handler.mount_inventory.clone()));
                }
                // Lectern books are readable via item(0). Removal must go through the controller.
                None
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
                let stack = match h.get_behaviour().cursor_stack.try_lock() {
                    Ok(guard) => guard,
                    Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
                    Err(std::sync::TryLockError::WouldBlock) => return None,
                };
                (!stack.is_empty()).then(|| Arc::new(Mutex::new(stack.clone())))
            })
            .flatten()
    }

    /// Sets the cursor stack only if this view is still current, syncing to Java and Bedrock clients.
    #[api(since = "0.3.0")]
    pub async fn set_cursor(&self, item: Option<ItemStack>) -> Result<(), ViewError> {
        let stack = match item {
            Some(item) => {
                let guard = item.lock().await;
                if guard.is_empty() {
                    pumpkin_data::item_stack::ItemStack::EMPTY.clone()
                } else {
                    guard.clone()
                }
            }
            None => pumpkin_data::item_stack::ItemStack::EMPTY.clone(),
        };
        self.0.with_screen_checked(|player, h| {
            let behaviour = h.get_behaviour_mut();
            let mut cursor = match behaviour.cursor_stack.try_lock() {
                Ok(guard) => guard,
                Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => return Err(ViewError::Busy),
            };
            *cursor = stack.clone();
            drop(cursor);
            behaviour
                .previous_cursor_stack
                .set_received_stack(stack.clone());
            let serializer = ItemStackSerializer::from(stack);
            player.enqueue_cursor_packet(&CSetCursorItem::new(&serializer));
            Ok(())
        })?
    }

    /// Updates or resets locked display slots for this viewer only.
    /// Rejects duplicate, interactive or out-of-range slots.
    #[api(since = "0.3.0")]
    pub async fn patch_display(&self, changes: Vec<SlotDisplayPatch>) -> Result<(), ViewError> {
        let size = self.0.with_screen_checked(|_, handler| {
            if !handler.as_any().is::<PluginScreenHandler>() {
                return Err(ViewError::Unsupported);
            }
            Ok(handler.get_behaviour().container_slots)
        })??;
        if changes.len() > size {
            return Err(ViewError::InvalidSlot);
        }
        let mut items = Vec::with_capacity(changes.len());
        for change in changes {
            let patch = match change.patch {
                DisplayPatch::Show(display) => {
                    let stack = match display.item {
                        Some(item) => {
                            let guard = item.lock().await;
                            if guard.is_empty() {
                                pumpkin_data::item_stack::ItemStack::EMPTY.clone()
                            } else {
                                guard.clone()
                            }
                        }
                        None => pumpkin_data::item_stack::ItemStack::EMPTY.clone(),
                    };
                    DisplaySlotPatch::Show {
                        item: stack,
                        button: display.button,
                    }
                }
                DisplayPatch::Reset => DisplaySlotPatch::Reset,
            };
            items.push((change.slot as usize, patch));
        }
        items.sort_unstable_by_key(|(index, _)| *index);
        if items.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return Err(ViewError::DuplicateSlot);
        }
        self.0.with_screen_checked(|_, handler| {
            let gui = handler
                .as_any_mut()
                .downcast_mut::<PluginScreenHandler>()
                .ok_or(ViewError::Unsupported)?;
            gui.patch_display(items).map_err(|err| match err {
                DisplayPatchError::InvalidSlot => ViewError::InvalidSlot,
                DisplayPatchError::InteractiveSlot => ViewError::InteractiveSlot,
            })
        })?
    }

    /// Retitles a Java plugin menu without replacing the session or cursor.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The guest transfers its title handle"
    )]
    #[api(since = "0.3.0")]
    pub fn set_title(&self, title: TextComponent) -> Result<(), ViewError> {
        self.0.with_screen_checked(|player, h| {
            if player.client.java().is_none() || !h.as_any().is::<PluginScreenHandler>() {
                return Err(ViewError::Unsupported);
            }
            let Some(screen) = h.window_type() else {
                return Err(ViewError::Unsupported);
            };
            player.set_current_screen_title(title.clone());
            player.try_send_client_packet(&COpenScreen::new(
                h.sync_id().into(),
                (screen as i32).into(),
                &title,
            ));
            h.sync_state();
            Ok(())
        })?
    }

    /// Sends a container property update (e.g. furnace progress, brewing time, lectern page)
    /// to this viewer when the view is a plugin menu.
    #[api(since = "0.3.0")]
    pub fn set_property(&self, property: u16, value: i16) -> Result<(), ViewError> {
        self.0.with_screen_checked(|player, h| {
            if !h.as_any().is::<PluginScreenHandler>() {
                return Err(ViewError::Unsupported);
            }
            let Ok(prop) = i16::try_from(property) else {
                return Err(ViewError::Unsupported);
            };
            player.enqueue_property_packet(
                &CSetContainerProperty::new(h.sync_id().into(), prop, value),
                h.window_type(),
            );
            Ok(())
        })?
    }

    /// Closes this view only if it is still the player's active view.
    #[api(blocking, since = "0.3.0")]
    pub fn close(&self) -> Result<(), ViewError> {
        let player = self.0.player.upgrade().ok_or(ViewError::Closed)?;
        match player.close_view(self.0.id) {
            Some(true) => Ok(()),
            Some(false) => Err(ViewError::Closed),
            None => Err(ViewError::Busy),
        }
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
            let inventory = gui.0.inner.blocking_lock().inventory.clone();
            inventory.set_stack(8, ItemStack::new(1, &Item::DIAMOND));

            let stack = inventory.get_stack(8);
            assert_eq!(stack.item, &Item::DIAMOND);
            assert_eq!(stack.item_count, 1);
            inventory.set_stack(9, ItemStack::new(1, &Item::DIAMOND));
            assert!(inventory.get_stack(9).is_empty());
        }
    }
}
