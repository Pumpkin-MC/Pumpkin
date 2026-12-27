use pumpkin_core::{entity::player::Player, plugin::api::gui::PluginInventory};
use pumpkin_data::item_stack::ItemStack as Stack;
use pumpkin_inventory::{
    Clearable, Inventory as Storage, player::player_inventory::PlayerInventory as Slots,
};
use pumpkin_macros::api;
use pumpkin_protocol::{
    codec::item_stack_seralizer::ItemStackSerializer,
    java::client::play::{CSetContainerSlot, CSetCursorItem, CSetPlayerInventory},
};
use ref_cast::RefCast;
use std::sync::{Arc, RwLock};
use tokio::sync::Mutex;

pub const API_SINCE: &str = "0.1.0";

#[api(import = "item-stack")]
pub type ItemStack = crate::item_stack::SharedStack;
#[api(import = "common")]
pub type Hand = crate::event_types::Hand;

/// A checked slot replacement. None expects or writes an empty slot.
#[api(since = "0.3.0")]
pub struct SlotChange {
    pub slot: u32,
    pub expected: Option<ItemStack>,
    pub replacement: Option<ItemStack>,
}

/// Both snapshots include the exact count and components before the transfer.
#[api(since = "0.3.0")]
pub struct InventoryTransfer {
    pub source_slot: u32,
    pub expected_source: ItemStack,
    pub destination_slot: u32,
    pub expected_destination: Option<ItemStack>,
    pub amount: u8,
}

/// A rejected operation leaves all involved slots untouched.
#[api(since = "0.3.0")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransactionError {
    UnsupportedInventory,
    Disconnected,
    Busy,
    InvalidSlot,
    DuplicateSlot,
    InvalidStack,
    InvalidAmount,
    Mismatch,
    NoSpace,
}

#[derive(Clone)]
pub enum InventoryProvider {
    Generic(Arc<dyn Storage>),
    PlayerMain(Arc<Player>),
    PlayerEnderChest(Arc<Player>),
}

/// Common inventory resource used across GUIs, player inventories, and containers.
#[repr(transparent)]
#[derive(RefCast)]
pub struct Inventory(pub InventoryProvider);

impl<'a> From<&'a InventoryProvider> for &'a Inventory {
    fn from(provider: &'a InventoryProvider) -> Self {
        Inventory::ref_cast(provider)
    }
}

fn snapshot(stack: Stack) -> Option<ItemStack> {
    (!stack.is_empty()).then(|| Arc::new(Mutex::new(stack)))
}

pub(crate) fn remove_stack(inventory: &dyn Storage, slot: usize) -> Option<ItemStack> {
    let stack = snapshot(inventory.remove_stack(slot))?;
    // Shelves follow vanilla removeItemNoUpdate and leave this to the caller.
    inventory.mark_dirty();
    Some(stack)
}

async fn unpack(item: Option<ItemStack>) -> Stack {
    match item {
        Some(item) => item.lock().await.clone(),
        None => Stack::EMPTY.clone(),
    }
}

fn item_id_matches(registry_key: &str, item_id: &str) -> bool {
    let normalized = item_id.strip_prefix("minecraft:").unwrap_or(item_id);
    registry_key == normalized || registry_key.strip_prefix("minecraft:") == Some(normalized)
}

fn edit_slots<T: AsMut<[Stack]>>(
    storage: &RwLock<T>,
    edit: impl FnOnce(&mut [Stack]) -> Result<(), TransactionError>,
) -> Result<(), TransactionError> {
    // Another transfer can hold the destination while targeting this inventory.
    let mut guard = storage.try_write().map_err(|_| TransactionError::Busy)?;
    edit(guard.as_mut())
}

async fn checked_stack(item: Option<ItemStack>) -> Result<Stack, TransactionError> {
    let Some(item) = item else {
        return Ok(Stack::EMPTY.clone());
    };
    let stack = item.lock().await;
    if stack.is_empty() {
        return Err(TransactionError::InvalidStack);
    }
    Ok(stack.clone())
}

fn matches_snapshot(stack: &Stack, expected: &Stack) -> bool {
    (stack.is_empty() && expected.is_empty()) || stack.are_equal(expected)
}

fn plugin_storage(inv: &dyn Storage) -> Result<&PluginInventory, TransactionError> {
    inv.as_any()
        .downcast_ref::<PluginInventory>()
        .ok_or(TransactionError::UnsupportedInventory)
}

impl Inventory {
    fn checked_size(&self) -> Result<usize, TransactionError> {
        if let InventoryProvider::Generic(inv) = &self.0 {
            let storage = plugin_storage(inv.as_ref())?;
            if !storage.is_live() {
                return Err(TransactionError::Disconnected);
            }
            return storage
                .slots
                .try_read()
                .map(|slots| slots.len())
                .map_err(|_| TransactionError::Busy);
        }
        Ok(self.size())
    }

    fn edit_storage(
        &self,
        edit: impl FnOnce(&mut [Stack]) -> Result<(), TransactionError>,
    ) -> Result<(), TransactionError> {
        match &self.0 {
            InventoryProvider::PlayerMain(player) | InventoryProvider::PlayerEnderChest(player)
                if player.client.closed() =>
            {
                Err(TransactionError::Disconnected)
            }
            InventoryProvider::PlayerMain(player) => {
                edit_slots(&player.inventory().main_inventory, edit)
            }
            InventoryProvider::PlayerEnderChest(player) => {
                edit_slots(&player.ender_chest_inventory().items, edit)
            }
            InventoryProvider::Generic(inv) => {
                let storage = plugin_storage(inv.as_ref())?;
                let _interaction = storage
                    .interaction
                    .try_lock()
                    .map_err(|_| TransactionError::Busy)?;
                edit_slots(storage.slots.as_ref(), |slots| {
                    if !storage.is_live() {
                        return Err(TransactionError::Disconnected);
                    }
                    edit(slots)
                })
            }
        }
    }

    fn same_storage(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (InventoryProvider::Generic(a), InventoryProvider::Generic(b)) => {
                matches!((plugin_storage(a.as_ref()), plugin_storage(b.as_ref())),
                    (Ok(a), Ok(b)) if Arc::ptr_eq(&a.slots, &b.slots))
            }
            (InventoryProvider::PlayerMain(a), InventoryProvider::PlayerMain(b))
            | (InventoryProvider::PlayerEnderChest(a), InventoryProvider::PlayerEnderChest(b)) => {
                Arc::ptr_eq(a, b)
            }
            _ => false,
        }
    }

    fn sync_changes(&self, mut slots: impl Iterator<Item = usize>) {
        match &self.0 {
            InventoryProvider::PlayerMain(player) => {
                let held = player.inventory().get_selected_slot() as usize;
                if slots.any(|slot| slot == held) {
                    player.sync_hand_slot(held, player.inventory().get_stack(held));
                } else {
                    player.sync_inventory_to_client();
                }
            }
            InventoryProvider::PlayerEnderChest(player) => player.sync_inventory_to_client(),
            InventoryProvider::Generic(_) => {}
        }
    }

    fn size(&self) -> usize {
        match &self.0 {
            InventoryProvider::Generic(inv) => inv.size(),
            InventoryProvider::PlayerMain(_) => 36,
            InventoryProvider::PlayerEnderChest(_) => 27,
        }
    }

    fn get_slot(&self, slot: usize) -> Stack {
        match &self.0 {
            InventoryProvider::Generic(inv) => inv.get_stack(slot),
            InventoryProvider::PlayerMain(player) => {
                if slot < 36 {
                    player.inventory().get_stack(slot)
                } else {
                    Stack::EMPTY.clone()
                }
            }
            InventoryProvider::PlayerEnderChest(player) => {
                if slot < 27 {
                    player.ender_chest_inventory().get_stack(slot)
                } else {
                    Stack::EMPTY.clone()
                }
            }
        }
    }

    fn set_slot(&self, slot: usize, stack: Stack) {
        match &self.0 {
            InventoryProvider::Generic(inv) => {
                inv.set_stack(slot, stack);
            }
            InventoryProvider::PlayerMain(player) => {
                if slot < 36 {
                    player.inventory().set_stack(slot, stack.clone());
                    player.sync_hand_slot(slot, stack);
                }
            }
            InventoryProvider::PlayerEnderChest(player) => {
                if slot < 27 {
                    player.ender_chest_inventory().set_stack(slot, stack);
                }
            }
        }
    }

    fn insert(&self, mut stack: Stack) -> Option<Stack> {
        if stack.is_empty() {
            return None;
        }
        let size = self.size();
        let max_per_slot = stack.get_max_stack_size().min(self.get_max_stack_size());

        if max_per_slot > 1 && stack.get_damage() == 0 {
            for slot in 0..size {
                if stack.is_empty() {
                    break;
                }
                let mut existing = self.get_slot(slot);
                if !existing.is_empty()
                    && existing.item_count < max_per_slot
                    && existing.are_items_and_components_equal(&stack)
                {
                    let transfer = stack.item_count.min(max_per_slot - existing.item_count);
                    if transfer > 0 {
                        existing.increment(transfer);
                        stack.decrement(transfer);
                        self.set_slot(slot, existing);
                    }
                }
            }
        }

        for slot in 0..size {
            if stack.is_empty() {
                break;
            }
            let existing = self.get_slot(slot);
            if existing.is_empty() {
                let transfer = stack.item_count.min(max_per_slot);
                if transfer > 0 {
                    let inserted = stack.split(transfer);
                    self.set_slot(slot, inserted);
                }
            }
        }

        (!stack.is_empty()).then_some(stack)
    }
}

#[api(resource, mapped)]
impl Inventory {
    /// Returns the number of slots in this inventory.
    #[must_use]
    pub fn get_size(&self) -> u32 {
        self.size() as u32
    }

    /// Atomically replace distinct slots if all snapshots still match.
    /// Supports player storage, ender chests and plugin GUI inventories.
    #[api(since = "0.3.0")]
    pub async fn apply_checked(&self, changes: Vec<SlotChange>) -> Result<(), TransactionError> {
        let size = self.checked_size()?;
        if changes.len() > size {
            return Err(TransactionError::InvalidSlot);
        }
        let limit = self.get_max_stack_size();
        let mut edits = Vec::with_capacity(changes.len());
        for change in changes {
            let slot = change.slot as usize;
            if slot >= size {
                return Err(TransactionError::InvalidSlot);
            }
            if edits.iter().any(|(index, _, _)| *index == slot) {
                return Err(TransactionError::DuplicateSlot);
            }
            let expected = checked_stack(change.expected).await?;
            let replacement = checked_stack(change.replacement).await?;
            if replacement.item_count > limit.min(replacement.get_max_stack_size()) {
                return Err(TransactionError::InvalidStack);
            }
            edits.push((slot, expected, replacement));
        }
        self.edit_storage(|slots| {
            for (slot, expected, _) in &edits {
                let current = slots.get(*slot).ok_or(TransactionError::InvalidSlot)?;
                if !matches_snapshot(current, expected) {
                    return Err(TransactionError::Mismatch);
                }
            }
            for (slot, _, replacement) in &mut edits {
                std::mem::swap(&mut slots[*slot], replacement);
            }
            Ok(())
        })?;
        self.sync_changes(edits.iter().map(|(slot, _, _)| *slot));
        Ok(())
    }

    /// Move the entire requested amount only if both slots still match and it fits.
    /// Supports player storage, ender chests and plugin GUI inventories.
    #[api(since = "0.3.0")]
    pub async fn transfer_to(
        &self,
        destination: &Self,
        transfer: InventoryTransfer,
    ) -> Result<(), TransactionError> {
        let from = transfer.source_slot as usize;
        let to = transfer.destination_slot as usize;
        let same = self.same_storage(destination);
        if same && from == to {
            return Err(TransactionError::DuplicateSlot);
        }
        let expected = checked_stack(Some(transfer.expected_source)).await?;
        let target = checked_stack(transfer.expected_destination).await?;
        let amount = transfer.amount;
        if amount == 0 || amount > expected.item_count {
            return Err(TransactionError::InvalidAmount);
        }
        let limit = destination
            .get_max_stack_size()
            .min(expected.get_max_stack_size());
        let move_items = |source: &mut Stack, dest: &mut Stack| {
            if !source.are_equal(&expected) || !matches_snapshot(dest, &target) {
                return Err(TransactionError::Mismatch);
            }
            if amount > limit
                || (!dest.is_empty()
                    && (!dest.are_items_and_components_equal(source)
                        || dest.item_count > limit - amount))
            {
                return Err(TransactionError::NoSpace);
            }
            if dest.is_empty() {
                *dest = source.split(amount);
            } else {
                source.decrement(amount);
                dest.increment(amount);
            }
            if source.is_empty() {
                *source = Stack::EMPTY.clone();
            }
            Ok(())
        };
        self.edit_storage(|slots| {
            if same {
                if let InventoryProvider::Generic(inv) = &destination.0
                    && !plugin_storage(inv.as_ref())?.is_live()
                {
                    return Err(TransactionError::Disconnected);
                }
                let [source, dest] = slots
                    .get_disjoint_mut([from, to])
                    .map_err(|_| TransactionError::InvalidSlot)?;
                move_items(source, dest)
            } else {
                let source = slots.get_mut(from).ok_or(TransactionError::InvalidSlot)?;
                destination.edit_storage(|other| {
                    move_items(
                        source,
                        other.get_mut(to).ok_or(TransactionError::InvalidSlot)?,
                    )
                })
            }
        })?;
        if same {
            self.sync_changes([from, to].into_iter());
        } else {
            self.sync_changes(std::iter::once(from));
            destination.sync_changes(std::iter::once(to));
        }
        Ok(())
    }

    /// Returns true if all slots in this inventory are empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        match &self.0 {
            InventoryProvider::Generic(inv) => inv.is_empty(),
            InventoryProvider::PlayerMain(player) => {
                let inv = player.inventory();
                (0..36).all(|slot| inv.get_stack(slot).is_empty())
            }
            InventoryProvider::PlayerEnderChest(player) => {
                let ec = player.ender_chest_inventory();
                (0..27).all(|slot| ec.get_stack(slot).is_empty())
            }
        }
    }

    /// Returns the item in the specified slot index, or none if empty.
    #[must_use]
    pub fn get_item(&self, slot: u32) -> Option<ItemStack> {
        snapshot(self.get_slot(slot as usize))
    }

    /// Sets the item in the specified slot index.
    pub async fn set_item(&self, slot: u32, item: Option<ItemStack>) {
        self.set_slot(slot as usize, unpack(item).await);
    }

    /// Removes and returns the item in the specified slot index.
    #[api(blocking)]
    #[must_use]
    pub fn remove_item(&self, slot: u32) -> Option<ItemStack> {
        let slot = slot as usize;
        let old_stack = match &self.0 {
            InventoryProvider::Generic(inv) => return remove_stack(inv.as_ref(), slot),
            InventoryProvider::PlayerMain(player) => {
                if slot < 36 {
                    let s = player.inventory().get_stack(slot);
                    player.inventory().set_stack(slot, Stack::EMPTY.clone());
                    player.sync_hand_slot(slot, Stack::EMPTY.clone());
                    s
                } else {
                    return None;
                }
            }
            InventoryProvider::PlayerEnderChest(player) => {
                if slot < 27 {
                    let s = player.ender_chest_inventory().get_stack(slot);
                    player
                        .ender_chest_inventory()
                        .set_stack(slot, Stack::EMPTY.clone());
                    s
                } else {
                    return None;
                }
            }
        };
        snapshot(old_stack)
    }

    /// Clears all items from this inventory.
    #[api(blocking)]
    pub fn clear(&self) {
        match &self.0 {
            InventoryProvider::Generic(inv) => {
                inv.clear();
                inv.mark_dirty();
            }
            InventoryProvider::PlayerMain(player) => {
                for slot in 0..36 {
                    player.inventory().set_stack(slot, Stack::EMPTY.clone());
                    player.try_send_slot_set_packet(&CSetPlayerInventory::new(
                        (slot as i32).into(),
                        &ItemStackSerializer::from(Stack::EMPTY.clone()),
                    ));
                }
                player.sync_hand_slot(
                    player.inventory().get_selected_slot() as usize,
                    Stack::EMPTY.clone(),
                );
            }
            InventoryProvider::PlayerEnderChest(player) => {
                player.ender_chest_inventory().clear();
            }
        }
    }

    /// Returns all items in this inventory as a list of slots.
    #[must_use]
    pub fn get_all_items(&self) -> Vec<Option<ItemStack>> {
        let size = self.size();
        let mut items = Vec::with_capacity(size);
        for slot in 0..size {
            items.push(snapshot(self.get_slot(slot)));
        }
        items
    }

    /// Sets all items in this inventory from a list.
    pub async fn set_all_items(&self, items: Vec<Option<ItemStack>>) {
        for (slot, item) in items.into_iter().take(self.size()).enumerate() {
            self.set_slot(slot, unpack(item).await);
        }
    }

    /// Returns all storage items in this inventory (excluding armor/offhand for player inventories).
    #[must_use]
    pub fn get_storage_contents(&self) -> Vec<Option<ItemStack>> {
        self.get_all_items()
    }

    /// Sets the storage items in this inventory from a list.
    pub async fn set_storage_contents(&self, items: Vec<Option<ItemStack>>) {
        self.set_all_items(items).await;
    }

    /// Counts the total number of items with the given ID in this inventory.
    #[must_use]
    pub fn count_item(&self, item_id: &str) -> u32 {
        let mut total = 0u32;
        let is_matching =
            |key: &str| key == item_id || key.strip_prefix("minecraft:") == Some(item_id);
        for slot in 0..self.size() {
            let s = self.get_slot(slot);
            if !s.is_empty() && is_matching(s.item.registry_key) {
                total += u32::from(s.item_count);
            }
        }
        total
    }

    /// Checks if the inventory contains at least one item with the given ID.
    #[must_use]
    pub fn contains_item(&self, item_id: &str) -> bool {
        self.count_item(item_id) > 0
    }

    /// Returns the maximum stack size allowed by this inventory.
    #[must_use]
    pub fn get_max_stack_size(&self) -> u8 {
        match &self.0 {
            InventoryProvider::Generic(inv) => inv.get_max_count_per_stack(),
            InventoryProvider::PlayerMain(player) => player.inventory().get_max_count_per_stack(),
            InventoryProvider::PlayerEnderChest(player) => {
                player.ender_chest_inventory().get_max_count_per_stack()
            }
        }
    }

    /// Inserts an item stack into the inventory, merging into existing partial matching stacks
    /// first and then filling empty slots. Returns any leftover item stack that could not fit.
    pub async fn add_item(&self, item: ItemStack) -> Option<ItemStack> {
        let stack = item.lock().await.clone();
        self.insert(stack).and_then(snapshot)
    }

    /// Inserts multiple item stacks into the inventory and returns any leftover stacks that could not fit.
    pub async fn add_items(&self, items: Vec<ItemStack>) -> Vec<ItemStack> {
        let mut leftovers = Vec::new();
        for item in items {
            if let Some(leftover) = self.add_item(item).await {
                leftovers.push(leftover);
            }
        }
        leftovers
    }

    /// Removes matching items from this inventory up to the stack count of the given item stack.
    /// Returns any leftover item stack that could not be removed (or none if all were removed).
    pub async fn remove_item_stack(&self, item: ItemStack) -> Option<ItemStack> {
        let mut target = item.lock().await.clone();
        if target.is_empty() {
            return None;
        }
        let size = self.size();

        for slot in (0..size).rev() {
            if target.is_empty() {
                break;
            }
            let mut existing = self.get_slot(slot);
            if !existing.is_empty() && existing.are_items_and_components_equal(&target) {
                let to_remove = existing.item_count.min(target.item_count);
                existing.decrement(to_remove);
                target.decrement(to_remove);
                self.set_slot(slot, existing);
            }
        }

        snapshot(target)
    }

    /// Removes matching items from this inventory for multiple item stacks.
    /// Returns any leftover item stacks that could not be removed.
    pub async fn remove_item_stacks(&self, items: Vec<ItemStack>) -> Vec<ItemStack> {
        let mut leftovers = Vec::new();
        for item in items {
            if let Some(leftover) = self.remove_item_stack(item).await {
                leftovers.push(leftover);
            }
        }
        leftovers
    }

    /// Removes up to `item.get-count()` items matching the given item stack (including components)
    /// across all slots. Returns the number of items that could not be removed (0 if all were removed).
    pub async fn remove_matching(&self, item: ItemStack) -> u32 {
        let target = item.lock().await.clone();
        if target.is_empty() {
            return 0;
        }
        let size = self.size();
        let mut remaining = u32::from(target.item_count);

        for slot in 0..size {
            if remaining == 0 {
                break;
            }
            let mut existing = self.get_slot(slot);
            if !existing.is_empty() && existing.are_items_and_components_equal(&target) {
                let take = u32::from(existing.item_count).min(remaining);
                existing.decrement(take as u8);
                remaining -= take;
                let updated = if existing.is_empty() {
                    Stack::EMPTY.clone()
                } else {
                    existing
                };
                self.set_slot(slot, updated);
            }
        }

        remaining
    }

    /// Removes up to `amount` items matching the given item ID across all slots.
    /// Returns the number of items that could not be removed (0 if all were removed).
    #[api(blocking)]
    #[must_use]
    pub fn remove_by_id(&self, item_id: &str, amount: u32) -> u32 {
        if amount == 0 {
            return 0;
        }
        let size = self.size();
        let mut remaining = amount;

        for slot in 0..size {
            if remaining == 0 {
                break;
            }
            let mut existing = self.get_slot(slot);
            if !existing.is_empty() && item_id_matches(existing.item.registry_key, item_id) {
                let take = u32::from(existing.item_count).min(remaining);
                existing.decrement(take as u8);
                remaining -= take;
                let updated = if existing.is_empty() {
                    Stack::EMPTY.clone()
                } else {
                    existing
                };
                self.set_slot(slot, updated);
            }
        }

        remaining
    }

    /// Removes all items matching the given item ID from this inventory and returns the total count removed.
    #[api(blocking)]
    #[must_use]
    pub fn remove_all_by_id(&self, item_id: &str) -> u32 {
        let size = self.size();
        let mut removed = 0u32;

        for slot in 0..size {
            let existing = self.get_slot(slot);
            if !existing.is_empty() && item_id_matches(existing.item.registry_key, item_id) {
                removed += u32::from(existing.item_count);
                self.set_slot(slot, Stack::EMPTY.clone());
            }
        }

        removed
    }

    /// Returns the index of the first empty slot in this inventory, if any.
    #[must_use]
    pub fn first_empty(&self) -> Option<u32> {
        for slot in 0..self.size() {
            if self.get_slot(slot).is_empty() {
                return Some(slot as u32);
            }
        }
        None
    }

    /// Returns the index of the first slot containing an item with the given ID, if any.
    #[must_use]
    pub fn first_by_id(&self, item_id: &str) -> Option<u32> {
        for slot in 0..self.size() {
            let s = self.get_slot(slot);
            if !s.is_empty() && item_id_matches(s.item.registry_key, item_id) {
                return Some(slot as u32);
            }
        }
        None
    }

    /// Returns the index of the first slot containing an item matching the given item stack
    /// (and optionally having at least the same stack count).
    pub async fn first_matching(&self, item: ItemStack, check_amount: bool) -> Option<u32> {
        let target = item.lock().await.clone();
        if target.is_empty() {
            return None;
        }
        for slot in 0..self.size() {
            let existing = self.get_slot(slot);
            if !existing.is_empty()
                && existing.are_items_and_components_equal(&target)
                && (!check_amount || existing.item_count >= target.item_count)
            {
                return Some(slot as u32);
            }
        }
        None
    }

    /// Returns the indices of all slots containing an item with the given ID.
    #[must_use]
    pub fn all_slots_by_id(&self, item_id: &str) -> Vec<u32> {
        let mut slots = Vec::new();
        for slot in 0..self.size() {
            let s = self.get_slot(slot);
            if !s.is_empty() && item_id_matches(s.item.registry_key, item_id) {
                slots.push(slot as u32);
            }
        }
        slots
    }

    /// Checks if the inventory contains at least `amount` items matching the given item stack (including components).
    pub async fn contains_at_least(&self, item: ItemStack, amount: u32) -> bool {
        amount == 0 || self.count_matching(item).await >= amount
    }

    /// Counts the total number of items matching the given item stack (including components) in this inventory.
    pub async fn count_matching(&self, item: ItemStack) -> u32 {
        let target = item.lock().await.clone();
        if target.is_empty() {
            return 0;
        }
        let mut total = 0u32;
        for slot in 0..self.size() {
            let existing = self.get_slot(slot);
            if !existing.is_empty() && existing.are_items_and_components_equal(&target) {
                total += u32::from(existing.item_count);
            }
        }
        total
    }

    /// Checks if the entire given item stack can fit into this inventory.
    pub async fn has_space_for(&self, item: ItemStack) -> bool {
        let target = item.lock().await.clone();
        if target.is_empty() {
            return true;
        }
        let size = self.size();
        let max_per_slot = target.get_max_stack_size().min(self.get_max_stack_size());
        let mut remaining = u32::from(target.item_count);

        for slot in 0..size {
            if remaining == 0 {
                return true;
            }
            let existing = self.get_slot(slot);
            if existing.is_empty() {
                remaining = remaining.saturating_sub(u32::from(max_per_slot));
            } else if max_per_slot > 1
                && target.get_damage() == 0
                && existing.item_count < max_per_slot
                && existing.are_items_and_components_equal(&target)
            {
                remaining = remaining.saturating_sub(u32::from(max_per_slot - existing.item_count));
            }
        }

        remaining == 0
    }
}

/// Specialized player inventory handle providing access to main inventory, armor, offhand, and hotbar.
#[repr(transparent)]
#[derive(RefCast)]
pub struct PlayerInventory(pub Arc<Player>);

impl<'a> From<&'a Arc<Player>> for &'a PlayerInventory {
    fn from(player: &'a Arc<Player>) -> Self {
        PlayerInventory::ref_cast(player)
    }
}

// Inventory indices and client container slots run in opposite directions for armor.
const BOOTS: (usize, i16) = (36, 8);
const LEGGINGS: (usize, i16) = (37, 7);
const CHESTPLATE: (usize, i16) = (38, 6);
const HELMET: (usize, i16) = (39, 5);
const OFF_HAND: (usize, i16) = (40, 45);

impl PlayerInventory {
    fn update_cursor_stack(&self, stack: &Stack) {
        let screen_handler_arc = self
            .0
            .current_screen_handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let mut handler = screen_handler_arc
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *handler
            .get_behaviour_mut()
            .cursor_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = stack.clone();
    }

    async fn set_equipment(&self, (index, slot): (usize, i16), item: Option<ItemStack>) {
        let stack = unpack(item).await;
        self.0.inventory().set_slot(index, stack.clone());
        let stack_serializer = ItemStackSerializer::from(stack);
        let packet = CSetContainerSlot::new(0, 0, slot, &stack_serializer);
        self.0.send_client_packet(&packet).await;
    }
}

#[api(resource, mapped)]
impl PlayerInventory {
    /// Returns the generic 36-slot inventory handle (hotbar + main storage).
    #[must_use]
    pub fn as_inventory(&self) -> Inventory {
        Inventory(InventoryProvider::PlayerMain(self.0.clone()))
    }

    /// Gives an item stack to the player using vanilla insertion priority (selected hotbar slot,
    /// offhand if matching, then main inventory), syncing updated slots to the client.
    /// If `drop-leftover` is true, any leftover items that do not fit are dropped into the world
    /// at the player's position and `none` is returned; otherwise the leftover stack is returned.
    #[api(blocking)]
    #[must_use]
    pub fn give_item(&self, item: ItemStack, drop_leftover: bool) -> Option<ItemStack> {
        let mut stack = Arc::try_unwrap(item)
            .map_or_else(|item| item.blocking_lock().clone(), Mutex::into_inner);
        if stack.is_empty() {
            return None;
        }
        let inv = self.0.inventory();
        let max_per_slot = stack
            .get_max_stack_size()
            .min(inv.get_max_count_per_stack());

        if max_per_slot > 1 && stack.get_damage() == 0 {
            let selected = inv.get_selected_slot() as usize;
            let priority_slots = [selected, Slots::OFF_HAND_SLOT];
            for slot in priority_slots.into_iter().chain(0..36) {
                if stack.is_empty() {
                    break;
                }
                let mut existing = inv.get_stack(slot);
                if !existing.is_empty()
                    && existing.item_count < max_per_slot
                    && existing.are_items_and_components_equal(&stack)
                {
                    let transfer = stack.item_count.min(max_per_slot - existing.item_count);
                    if transfer > 0 {
                        existing.increment(transfer);
                        stack.decrement(transfer);
                        inv.set_stack(slot, existing.clone());
                        self.0.sync_hand_slot(slot, existing);
                    }
                }
            }
        }

        for slot in 0..36 {
            if stack.is_empty() {
                break;
            }
            let existing = inv.get_stack(slot);
            if existing.is_empty() {
                let transfer = stack.item_count.min(max_per_slot);
                if transfer > 0 {
                    let inserted = stack.split(transfer);
                    inv.set_stack(slot, inserted.clone());
                    self.0.sync_hand_slot(slot, inserted);
                }
            }
        }

        if stack.is_empty() {
            None
        } else if drop_leftover {
            self.0.drop_item(stack);
            None
        } else {
            snapshot(stack)
        }
    }

    /// Returns the item currently held on the player's screen cursor, if any.
    #[must_use]
    pub fn get_cursor_item(&self) -> Option<ItemStack> {
        let screen_handler_arc = self
            .0
            .current_screen_handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let handler = screen_handler_arc
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let cursor = handler
            .get_behaviour()
            .cursor_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        drop(handler);
        snapshot(cursor)
    }

    /// Sets the item held on the player's screen cursor and syncs it to the client.
    pub async fn set_cursor_item(&self, item: Option<ItemStack>) {
        let stack = unpack(item).await;
        self.update_cursor_stack(&stack);
        let serializer = ItemStackSerializer::from(stack);
        let packet = CSetCursorItem::new(&serializer);
        self.0.send_client_packet(&packet).await;
    }

    /// Synchronizes the full player inventory and open container slots to the client.
    pub fn sync(&self) {
        self.0.sync_inventory_to_client();
    }

    /// Returns the 36 main storage slots of the player inventory.
    #[must_use]
    pub fn get_storage_contents(&self) -> Vec<Option<ItemStack>> {
        let inv = self.0.inventory();
        let mut items = Vec::with_capacity(36);
        for slot in 0..36 {
            items.push(snapshot(inv.get_stack(slot)));
        }
        items
    }

    /// Sets the 36 main storage slots of the player inventory.
    pub async fn set_storage_contents(&self, items: Vec<Option<ItemStack>>) {
        for (slot, item) in items.into_iter().take(36).enumerate() {
            let stack = unpack(item).await;
            self.0.inventory().set_stack(slot, stack.clone());
            self.0.sync_hand_slot(slot, stack);
        }
    }

    /// Returns the armor contents as a list: [boots, leggings, chestplate, helmet].
    #[must_use]
    pub fn get_armor_contents(&self) -> Vec<Option<ItemStack>> {
        let inv = self.0.inventory();
        [BOOTS.0, LEGGINGS.0, CHESTPLATE.0, HELMET.0]
            .into_iter()
            .map(|slot| snapshot(inv.get_stack(slot)))
            .collect()
    }

    /// Sets the armor contents from a list: [boots, leggings, chestplate, helmet].
    pub async fn set_armor_contents(&self, items: Vec<Option<ItemStack>>) {
        let mut iter = items.into_iter();
        let boots = iter.next().flatten();
        let leggings = iter.next().flatten();
        let chestplate = iter.next().flatten();
        let helmet = iter.next().flatten();
        self.set_boots(boots).await;
        self.set_leggings(leggings).await;
        self.set_chestplate(chestplate).await;
        self.set_helmet(helmet).await;
    }

    /// Returns the item currently held in the specified hand.
    #[must_use]
    pub fn get_item_in_hand(&self, hand: Hand) -> Option<ItemStack> {
        snapshot(self.0.inventory().get_stack_in_hand(hand))
    }

    /// Sets the item in the specified hand.
    pub async fn set_item_in_hand(&self, hand: Hand, item: Option<ItemStack>) {
        let stack = unpack(item).await;
        let slot = match hand {
            Hand::Right => self.0.inventory().get_selected_slot() as usize,
            Hand::Left => Slots::OFF_HAND_SLOT,
        };
        self.0.inventory().set_stack(slot, stack.clone());
        self.0.sync_hand_slot(slot, stack);
    }

    /// Returns the item currently held in the player's main hand.
    #[must_use]
    pub fn get_main_hand(&self) -> Option<ItemStack> {
        self.get_item_in_hand(Hand::Right)
    }

    /// Sets the item currently held in the player's main hand.
    pub async fn set_main_hand(&self, item: Option<ItemStack>) {
        self.set_item_in_hand(Hand::Right, item).await;
    }

    /// Returns the currently selected hotbar slot index (0-8).
    #[must_use]
    pub fn get_selected_slot(&self) -> u8 {
        self.0.inventory().get_selected_slot()
    }

    /// Sets the currently selected hotbar slot index (0-8).
    pub fn set_selected_slot(&self, slot: u8) {
        if slot < 9 {
            self.0.inventory().set_selected_slot(slot);
        }
    }

    /// Armor slot accessors
    #[must_use]
    pub fn get_helmet(&self) -> Option<ItemStack> {
        snapshot(self.0.inventory().get_slot(HELMET.0))
    }

    pub async fn set_helmet(&self, item: Option<ItemStack>) {
        self.set_equipment(HELMET, item).await;
    }

    #[must_use]
    pub fn get_chestplate(&self) -> Option<ItemStack> {
        snapshot(self.0.inventory().get_slot(CHESTPLATE.0))
    }

    pub async fn set_chestplate(&self, item: Option<ItemStack>) {
        self.set_equipment(CHESTPLATE, item).await;
    }

    #[must_use]
    pub fn get_leggings(&self) -> Option<ItemStack> {
        snapshot(self.0.inventory().get_slot(LEGGINGS.0))
    }

    pub async fn set_leggings(&self, item: Option<ItemStack>) {
        self.set_equipment(LEGGINGS, item).await;
    }

    #[must_use]
    pub fn get_boots(&self) -> Option<ItemStack> {
        snapshot(self.0.inventory().get_slot(BOOTS.0))
    }

    pub async fn set_boots(&self, item: Option<ItemStack>) {
        self.set_equipment(BOOTS, item).await;
    }

    #[must_use]
    pub fn get_off_hand(&self) -> Option<ItemStack> {
        snapshot(self.0.inventory().get_slot(OFF_HAND.0))
    }

    pub async fn set_off_hand(&self, item: Option<ItemStack>) {
        self.set_equipment(OFF_HAND, item).await;
    }

    /// Clears all armor slots.
    pub async fn clear_armor(&self) {
        self.set_helmet(None).await;
        self.set_chestplate(None).await;
        self.set_leggings(None).await;
        self.set_boots(None).await;
    }

    /// Clears the 36 main inventory slots.
    #[api(blocking)]
    pub fn clear_main(&self) {
        self.as_inventory().clear();
    }

    /// Clears all slots (main inventory, armor, offhand).
    pub async fn clear_all(&self) {
        self.clear_main();
        self.clear_armor().await;
        self.set_off_hand(None).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::item::Item;

    fn gui() -> Inventory {
        let storage = Arc::new(PluginInventory::new(9));
        Inventory(InventoryProvider::Generic(storage))
    }

    #[tokio::test]
    async fn rejected_reward_leaves_payment_in_place() {
        let inventory = gui();
        let payment = Stack::new(4, &Item::EMERALD);
        let mut named = Stack::new(1, &Item::DIAMOND);
        named.set_custom_name("Already claimed".into());
        inventory.set_slot(0, payment.clone());
        inventory.set_slot(1, named.clone());
        let purchase = |expected| {
            vec![
                SlotChange {
                    slot: 0,
                    expected: snapshot(payment.clone()),
                    replacement: None,
                },
                SlotChange {
                    slot: 1,
                    expected,
                    replacement: snapshot(Stack::new(2, &Item::DIAMOND)),
                },
            ]
        };
        let stale = purchase(snapshot(Stack::new(1, &Item::DIAMOND)));
        assert_eq!(
            inventory.apply_checked(stale).await,
            Err(TransactionError::Mismatch)
        );
        assert!(inventory.get_slot(0).are_equal(&payment));
        assert!(inventory.get_slot(1).are_equal(&named));

        let valid = purchase(snapshot(named));
        assert_eq!(inventory.apply_checked(valid).await, Ok(()));
        assert!(inventory.get_slot(0).is_empty());
        assert!(
            inventory
                .get_slot(1)
                .are_equal(&Stack::new(2, &Item::DIAMOND))
        );
    }

    #[tokio::test]
    async fn transfer_checks_capacity_and_rejects_replaying_the_same_snapshot() {
        let source = gui();
        let destination = gui();
        source.set_slot(0, Stack::new(3, &Item::EMERALD));
        destination.set_slot(1, Stack::new(63, &Item::EMERALD));
        let request = |amount| InventoryTransfer {
            source_slot: 0,
            expected_source: Arc::new(Mutex::new(Stack::new(3, &Item::EMERALD))),
            destination_slot: 1,
            expected_destination: snapshot(Stack::new(63, &Item::EMERALD)),
            amount,
        };
        assert_eq!(
            source.transfer_to(&destination, request(2)).await,
            Err(TransactionError::NoSpace)
        );
        assert_eq!(source.transfer_to(&destination, request(1)).await, Ok(()));
        assert_eq!(
            source.transfer_to(&destination, request(1)).await,
            Err(TransactionError::Mismatch)
        );
        assert_eq!(source.get_slot(0).item_count, 2);
        assert_eq!(destination.get_slot(1).item_count, 64);
    }

    #[tokio::test]
    async fn two_handles_to_the_same_gui_share_one_transfer_lock() {
        let source = gui();
        let destination = Inventory(source.0.clone());
        let stack = Stack::new(2, &Item::EMERALD);
        source.set_slot(0, stack.clone());
        let request = |destination_slot| InventoryTransfer {
            source_slot: 0,
            expected_source: Arc::new(Mutex::new(stack.clone())),
            destination_slot,
            expected_destination: None,
            amount: 2,
        };
        assert_eq!(
            source.transfer_to(&destination, request(0)).await,
            Err(TransactionError::DuplicateSlot)
        );
        assert_eq!(source.transfer_to(&destination, request(1)).await, Ok(()));
        assert!(source.get_slot(0).is_empty());
        assert!(destination.get_slot(1).are_equal(&stack));
    }
}
