use pumpkin_core::{
    block::entities::{
        BlockEntity, barrel::BarrelBlockEntity, chest::ChestBlockEntity,
        dispenser::DispenserBlockEntity, dropper::DropperBlockEntity, hopper::HopperBlockEntity,
        shulker_box::ShulkerBoxBlockEntity, trapped_chest::TrappedChestBlockEntity,
    },
    entity::player::Player,
    plugin::api::gui::PluginInventory,
};
use pumpkin_data::item_stack::ItemStack as Stack;
use pumpkin_inventory::{
    Clearable, Inventory as Storage, SimpleInventory, double::DoubleInventory,
    player::player_inventory::PlayerInventory as Slots, transaction::TransactionGate,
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
    ViewClosed,
    /// The container block was removed or its chunk unloaded.
    InventoryRemoved,
    /// A menu interaction or another transaction is using the inventory. Try again.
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

#[derive(Clone, Copy)]
enum LeafStorage<'a> {
    PlayerMain(&'a Arc<Player>),
    PlayerEnderChest(&'a Arc<Player>),
    Plugin(&'a PluginInventory),
    Simple(&'a SimpleInventory),
    Chest(&'a ChestBlockEntity),
    TrappedChest(&'a TrappedChestBlockEntity),
    Barrel(&'a BarrelBlockEntity),
    Hopper(&'a HopperBlockEntity),
    ShulkerBox(&'a ShulkerBoxBlockEntity),
    Dispenser(&'a DispenserBlockEntity),
    Dropper(&'a DropperBlockEntity),
}

impl<'a> LeafStorage<'a> {
    fn from_generic(inv: &'a dyn Storage) -> Result<Self, TransactionError> {
        let any = inv.as_any();
        if let Some(p) = any.downcast_ref::<PluginInventory>() {
            return Ok(Self::Plugin(p));
        }
        if let Some(s) = any.downcast_ref::<SimpleInventory>() {
            return Ok(Self::Simple(s));
        }
        if let Some(c) = any.downcast_ref::<ChestBlockEntity>() {
            return Ok(Self::Chest(c));
        }
        if let Some(c) = any.downcast_ref::<TrappedChestBlockEntity>() {
            return Ok(Self::TrappedChest(c));
        }
        if let Some(b) = any.downcast_ref::<BarrelBlockEntity>() {
            return Ok(Self::Barrel(b));
        }
        if let Some(h) = any.downcast_ref::<HopperBlockEntity>() {
            return Ok(Self::Hopper(h));
        }
        if let Some(s) = any.downcast_ref::<ShulkerBoxBlockEntity>() {
            return Ok(Self::ShulkerBox(s));
        }
        if let Some(d) = any.downcast_ref::<DispenserBlockEntity>() {
            return Ok(Self::Dispenser(d));
        }
        if let Some(d) = any.downcast_ref::<DropperBlockEntity>() {
            return Ok(Self::Dropper(d));
        }
        Err(TransactionError::UnsupportedInventory)
    }

    fn lock_id(self) -> usize {
        match self {
            Self::PlayerMain(p) => (&raw const p.inventory().main_inventory).cast::<()>() as usize,
            Self::PlayerEnderChest(p) => {
                (&raw const p.ender_chest_inventory().items).cast::<()>() as usize
            }
            Self::Plugin(p) => Arc::as_ptr(&p.slots).cast::<()>() as usize,
            Self::Simple(s) => (&raw const s.stacks).cast::<()>() as usize,
            Self::Chest(c) => (&raw const c.items).cast::<()>() as usize,
            Self::TrappedChest(c) => (&raw const c.items).cast::<()>() as usize,
            Self::Barrel(b) => (&raw const b.items).cast::<()>() as usize,
            Self::Hopper(h) => (&raw const h.items).cast::<()>() as usize,
            Self::ShulkerBox(s) => (&raw const s.items).cast::<()>() as usize,
            Self::Dispenser(d) => (&raw const d.items).cast::<()>() as usize,
            Self::Dropper(d) => (&raw const d.items).cast::<()>() as usize,
        }
    }

    fn gate(self) -> Option<&'a TransactionGate> {
        match self {
            Self::PlayerMain(p) => Some(&p.inventory().gate),
            Self::PlayerEnderChest(p) => Some(&p.ender_chest_inventory().gate),
            Self::Plugin(_) => None,
            Self::Simple(s) => Some(&s.gate),
            Self::Chest(c) => Some(&c.gate),
            Self::TrappedChest(c) => Some(&c.gate),
            Self::Barrel(b) => Some(&b.gate),
            Self::Hopper(h) => Some(&h.gate),
            Self::ShulkerBox(s) => Some(&s.gate),
            Self::Dispenser(d) => Some(&d.gate),
            Self::Dropper(d) => Some(&d.gate),
        }
    }

    fn check_live(self, require_view: Option<u64>) -> Result<(), TransactionError> {
        if self.gate().is_some_and(TransactionGate::is_removed) {
            return Err(TransactionError::InventoryRemoved);
        }
        match self {
            Self::PlayerMain(p) | Self::PlayerEnderChest(p) => {
                if p.client.closed() {
                    return Err(TransactionError::Disconnected);
                }
                if require_view.is_some_and(|view_id| view_id == 0 || p.active_view_id() != view_id)
                {
                    return Err(TransactionError::ViewClosed);
                }
                Ok(())
            }
            Self::Plugin(p) => {
                if !p.is_live() {
                    return Err(TransactionError::ViewClosed);
                }
                Ok(())
            }
            // Pending loot is persisted instead of the slot array until the first open.
            Self::Chest(c) if c.has_loot_table() => Err(TransactionError::UnsupportedInventory),
            Self::TrappedChest(c) if c.has_loot_table() => {
                Err(TransactionError::UnsupportedInventory)
            }
            _ => Ok(()),
        }
    }

    fn interaction_lock(self) -> Option<(usize, &'a std::sync::Mutex<()>)> {
        match self {
            Self::Plugin(p) => Some((
                Arc::as_ptr(&p.interaction).cast::<()>() as usize,
                p.interaction.as_ref(),
            )),
            _ => None,
        }
    }

    fn mark_dirty_if_container(self) {
        match self {
            Self::Chest(c) => c.mark_dirty(),
            Self::TrappedChest(c) => c.mark_dirty(),
            Self::Barrel(b) => b.mark_dirty(),
            Self::Hopper(h) => h.mark_dirty(),
            Self::ShulkerBox(s) => s.mark_dirty(),
            Self::Dispenser(d) => d.mark_dirty(),
            Self::Dropper(d) => d.mark_dirty(),
            _ => {}
        }
    }

    fn with_write_guard<R>(
        self,
        f: impl FnOnce(&mut [Stack]) -> Result<R, TransactionError>,
    ) -> Result<R, TransactionError> {
        fn lock_rw<T: AsMut<[Stack]>, R>(
            lock: &RwLock<T>,
            f: impl FnOnce(&mut [Stack]) -> Result<R, TransactionError>,
        ) -> Result<R, TransactionError> {
            let mut guard = lock
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            f(guard.as_mut())
        }
        match self {
            Self::PlayerMain(p) => lock_rw(&p.inventory().main_inventory, f),
            Self::PlayerEnderChest(p) => lock_rw(&p.ender_chest_inventory().items, f),
            Self::Plugin(p) => lock_rw(p.slots.as_ref(), f),
            Self::Simple(s) => lock_rw(&s.stacks, f),
            Self::Chest(c) => lock_rw(&c.items, f),
            Self::TrappedChest(c) => lock_rw(&c.items, f),
            Self::Barrel(b) => lock_rw(&b.items, f),
            Self::Hopper(h) => lock_rw(&h.items, f),
            Self::ShulkerBox(s) => lock_rw(&s.items, f),
            Self::Dispenser(d) => lock_rw(&d.items, f),
            Self::Dropper(d) => lock_rw(&d.items, f),
        }
    }
}

enum ResolvedStorage<'a> {
    Single(LeafStorage<'a>),
    Double {
        first: LeafStorage<'a>,
        first_size: usize,
        second: LeafStorage<'a>,
    },
}

impl<'a> ResolvedStorage<'a> {
    fn from_provider(provider: &'a InventoryProvider) -> Result<Self, TransactionError> {
        match provider {
            InventoryProvider::PlayerMain(p) => Ok(Self::Single(LeafStorage::PlayerMain(p))),
            InventoryProvider::PlayerEnderChest(p) => {
                Ok(Self::Single(LeafStorage::PlayerEnderChest(p)))
            }
            InventoryProvider::Generic(inv) => {
                if let Some(double) = inv.as_any().downcast_ref::<DoubleInventory>() {
                    let (first, second) = double.parts();
                    Ok(Self::Double {
                        first: LeafStorage::from_generic(first.as_ref())?,
                        first_size: first.size(),
                        second: LeafStorage::from_generic(second.as_ref())?,
                    })
                } else {
                    Ok(Self::Single(LeafStorage::from_generic(inv.as_ref())?))
                }
            }
        }
    }

    fn player(&self) -> Option<&Player> {
        match self {
            Self::Single(LeafStorage::PlayerMain(p) | LeafStorage::PlayerEnderChest(p)) => Some(p),
            _ => None,
        }
    }

    fn check_live(&self, require_view: Option<u64>) -> Result<(), TransactionError> {
        match self {
            Self::Single(leaf) => leaf.check_live(require_view),
            Self::Double { first, second, .. } => {
                first.check_live(require_view)?;
                second.check_live(require_view)
            }
        }
    }

    const fn resolve_slot(&self, slot: usize) -> (LeafStorage<'a>, usize) {
        match self {
            Self::Single(leaf) => (*leaf, slot),
            Self::Double {
                first,
                first_size,
                second,
            } => {
                if slot < *first_size {
                    (*first, slot)
                } else {
                    (*second, slot - *first_size)
                }
            }
        }
    }

    fn push_leaves(&self, out: &mut Vec<LeafStorage<'a>>) {
        match self {
            Self::Single(leaf) => out.push(*leaf),
            Self::Double { first, second, .. } => {
                out.push(*first);
                out.push(*second);
            }
        }
    }
}

/// Claims every inventory with `try_lock`, so slot clicks cannot deadlock with it, then takes the
/// slot locks in ascending `lock_id` order.
fn lock_leaves_ordered<R>(
    leaves: &[LeafStorage<'_>],
    f: impl FnOnce(&mut [(usize, &mut [Stack])]) -> Result<R, TransactionError>,
) -> Result<R, TransactionError> {
    let mut interactions: Vec<_> = leaves
        .iter()
        .filter_map(|leaf| leaf.interaction_lock())
        .collect();
    interactions.sort_unstable_by_key(|(id, _)| *id);
    interactions.dedup_by_key(|(id, _)| *id);
    let mut interaction_guards = Vec::with_capacity(interactions.len());
    for (_, mutex) in interactions {
        let guard = match mutex.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return Err(TransactionError::Busy),
        };
        interaction_guards.push(guard);
    }
    // Leaves are distinct, so no gate is claimed twice.
    let gates = leaves
        .iter()
        .filter_map(|leaf| leaf.gate())
        .map(|gate| gate.try_transact().ok_or(TransactionError::Busy))
        .collect::<Result<Vec<_>, _>>()?;
    let result = match leaves {
        [] => f(&mut []),
        [a] => a.with_write_guard(|sa| f(&mut [(a.lock_id(), sa)])),
        [a, b] => a.with_write_guard(|sa| {
            b.with_write_guard(|sb| f(&mut [(a.lock_id(), sa), (b.lock_id(), sb)]))
        }),
        [a, b, c] => a.with_write_guard(|sa| {
            b.with_write_guard(|sb| {
                c.with_write_guard(|sc| {
                    f(&mut [(a.lock_id(), sa), (b.lock_id(), sb), (c.lock_id(), sc)])
                })
            })
        }),
        [a, b, c, d] => a.with_write_guard(|sa| {
            b.with_write_guard(|sb| {
                c.with_write_guard(|sc| {
                    d.with_write_guard(|sd| {
                        f(&mut [
                            (a.lock_id(), sa),
                            (b.lock_id(), sb),
                            (c.lock_id(), sc),
                            (d.lock_id(), sd),
                        ])
                    })
                })
            })
        }),
        _ => Err(TransactionError::UnsupportedInventory),
    };
    drop(gates);
    drop(interaction_guards);
    result
}

fn collect_canonical_leaves<'a>(storages: &[&ResolvedStorage<'a>]) -> Vec<LeafStorage<'a>> {
    let mut leaves = Vec::with_capacity(4);
    for storage in storages {
        storage.push_leaves(&mut leaves);
    }
    leaves.sort_unstable_by_key(|leaf| leaf.lock_id());
    leaves.dedup_by_key(|leaf| leaf.lock_id());
    leaves
}

impl Inventory {
    fn can_store(&self, slot: usize, stack: &Stack) -> bool {
        stack.is_empty()
            || match &self.0 {
                InventoryProvider::Generic(inv) => inv.is_valid_slot_for(slot, stack),
                InventoryProvider::PlayerMain(p) => p.inventory().is_valid_slot_for(slot, stack),
                InventoryProvider::PlayerEnderChest(p) => {
                    p.ender_chest_inventory().is_valid_slot_for(slot, stack)
                }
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
    /// Creates a standalone virtual inventory independent of any open GUI.
    /// Size must be between 1 and 256 slots.
    #[api(static_method, since = "0.3.0")]
    #[must_use]
    pub fn create(size: u32) -> Option<Self> {
        if size == 0 || size > 256 {
            return None;
        }
        Some(Self(InventoryProvider::Generic(Arc::new(
            PluginInventory::new(size as usize),
        ))))
    }

    /// Returns the number of slots in this inventory.
    #[must_use]
    pub fn get_size(&self) -> u32 {
        self.size() as u32
    }

    /// Atomically replace distinct slots if all snapshots still match.
    /// Supports player storage, ender chests, plugin inventories, and standard block containers.
    #[api(since = "0.3.0")]
    pub async fn apply_checked(&self, changes: Vec<SlotChange>) -> Result<(), TransactionError> {
        self.exchange(self, changes, Vec::new(), None).await
    }

    /// Move the entire requested amount only if both slots still match and it fits.
    /// Supports player storage, ender chests, plugin inventories, and standard block containers.
    #[api(since = "0.3.0")]
    pub async fn transfer_to(
        &self,
        destination: &Self,
        transfer: InventoryTransfer,
    ) -> Result<(), TransactionError> {
        let src_storage = ResolvedStorage::from_provider(&self.0)?;
        let dst_storage = ResolvedStorage::from_provider(&destination.0)?;
        src_storage.check_live(None)?;
        dst_storage.check_live(None)?;
        let from = transfer.source_slot as usize;
        let to = transfer.destination_slot as usize;
        if from >= self.size() || to >= destination.size() {
            return Err(TransactionError::InvalidSlot);
        }
        let (src_leaf, src_local) = src_storage.resolve_slot(from);
        let (dst_leaf, dst_local) = dst_storage.resolve_slot(to);
        let src_id = src_leaf.lock_id();
        let dst_id = dst_leaf.lock_id();
        if src_id == dst_id && src_local == dst_local {
            return Err(TransactionError::DuplicateSlot);
        }
        let expected = checked_stack(Some(transfer.expected_source)).await?;
        let target = checked_stack(transfer.expected_destination).await?;
        let amount = transfer.amount;
        if amount == 0 || amount > expected.item_count {
            return Err(TransactionError::InvalidAmount);
        }
        if !destination.can_store(to, &expected) {
            return Err(TransactionError::InvalidStack);
        }
        let limit = destination
            .get_max_stack_size()
            .min(expected.get_max_stack_size());
        let move_items = |source: &mut Stack, dest: &mut Stack| {
            if !source.are_equal(&expected) || !dest.is_same_stack(&target) {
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
        let leaves = collect_canonical_leaves(&[&src_storage, &dst_storage]);
        lock_leaves_ordered(&leaves, |locked| {
            src_storage.check_live(None)?;
            dst_storage.check_live(None)?;
            if src_id == dst_id {
                let (_, slots) = locked
                    .iter_mut()
                    .find(|(id, _)| *id == src_id)
                    .ok_or(TransactionError::UnsupportedInventory)?;
                let [source, dest] = slots
                    .get_disjoint_mut([src_local, dst_local])
                    .map_err(|_| TransactionError::InvalidSlot)?;
                move_items(source, dest)
            } else {
                let src_pos = locked
                    .iter()
                    .position(|(id, _)| *id == src_id)
                    .ok_or(TransactionError::UnsupportedInventory)?;
                let dst_pos = locked
                    .iter()
                    .position(|(id, _)| *id == dst_id)
                    .ok_or(TransactionError::UnsupportedInventory)?;
                let [(_, src_slots), (_, dst_slots)] = locked
                    .get_disjoint_mut([src_pos, dst_pos])
                    .map_err(|_| TransactionError::UnsupportedInventory)?;
                let source = src_slots
                    .get_mut(src_local)
                    .ok_or(TransactionError::InvalidSlot)?;
                let dest = dst_slots
                    .get_mut(dst_local)
                    .ok_or(TransactionError::InvalidSlot)?;
                move_items(source, dest)
            }?;
            src_leaf.mark_dirty_if_container();
            if dst_id != src_id {
                dst_leaf.mark_dirty_if_container();
            }
            Ok(())
        })?;
        if src_id == dst_id {
            self.sync_changes([from, to].into_iter());
        } else {
            self.sync_changes(std::iter::once(from));
            destination.sync_changes(std::iter::once(to));
        }
        Ok(())
    }

    /// Atomically validates and applies slot replacements across this inventory and `other`.
    /// When `require-view` is provided, checks that `self`'s player (or `other`'s player when
    /// `self` is not a player inventory) still has that view open before committing.
    /// Rejects all changes without writing if any snapshot mismatches or lock target is invalid.
    #[api(since = "0.3.0")]
    #[allow(clippy::too_many_lines)]
    pub async fn exchange(
        &self,
        other: &Self,
        self_changes: Vec<SlotChange>,
        other_changes: Vec<SlotChange>,
        require_view: Option<u64>,
    ) -> Result<(), TransactionError> {
        let self_storage = ResolvedStorage::from_provider(&self.0)?;
        let other_storage = ResolvedStorage::from_provider(&other.0)?;
        if require_view == Some(0) {
            return Err(TransactionError::ViewClosed);
        }
        let view_owner = self_storage.player().or_else(|| other_storage.player());
        if require_view.is_some() && view_owner.is_none() {
            return Err(TransactionError::UnsupportedInventory);
        }
        let self_view = require_view.filter(|_| self_storage.player().is_some());
        let other_view = require_view.filter(|_| self_storage.player().is_none());
        self_storage.check_live(self_view)?;
        other_storage.check_live(other_view)?;
        let self_size = self.size();
        let other_size = other.size();
        if self_changes.len() > self_size || other_changes.len() > other_size {
            return Err(TransactionError::InvalidSlot);
        }
        let self_limit = self.get_max_stack_size();
        let other_limit = other.get_max_stack_size();
        let mut edits: Vec<(usize, usize, bool, usize, Stack, Stack)> =
            Vec::with_capacity(self_changes.len() + other_changes.len());

        for (is_self, changes, storage, size, limit) in [
            (true, self_changes, &self_storage, self_size, self_limit),
            (
                false,
                other_changes,
                &other_storage,
                other_size,
                other_limit,
            ),
        ] {
            for change in changes {
                let slot = change.slot as usize;
                if slot >= size {
                    return Err(TransactionError::InvalidSlot);
                }
                let (leaf, local_slot) = storage.resolve_slot(slot);
                let leaf_id = leaf.lock_id();
                if edits
                    .iter()
                    .any(|(id, idx, _, _, _, _)| *id == leaf_id && *idx == local_slot)
                {
                    return Err(TransactionError::DuplicateSlot);
                }
                let expected = checked_stack(change.expected).await?;
                let replacement = checked_stack(change.replacement).await?;
                let inventory = if is_self { self } else { other };
                if replacement.item_count > limit.min(replacement.get_max_stack_size())
                    || !inventory.can_store(slot, &replacement)
                {
                    return Err(TransactionError::InvalidStack);
                }
                edits.push((leaf_id, local_slot, is_self, slot, expected, replacement));
            }
        }

        let leaves = collect_canonical_leaves(&[&self_storage, &other_storage]);
        lock_leaves_ordered(&leaves, |locked| {
            let _transition = view_owner
                .filter(|_| require_view.is_some())
                .map(|player| {
                    player
                        .begin_screen_transition()
                        .ok_or(TransactionError::Busy)
                })
                .transpose()?;
            self_storage.check_live(self_view)?;
            other_storage.check_live(other_view)?;
            for (leaf_id, local_slot, _, _, expected, _) in &edits {
                let (_, slots) = locked
                    .iter()
                    .find(|(id, _)| id == leaf_id)
                    .ok_or(TransactionError::UnsupportedInventory)?;
                let current = slots
                    .get(*local_slot)
                    .ok_or(TransactionError::InvalidSlot)?;
                if !current.is_same_stack(expected) {
                    return Err(TransactionError::Mismatch);
                }
            }
            for (leaf_id, local_slot, _, _, _, replacement) in &mut edits {
                let (_, slots) = locked
                    .iter_mut()
                    .find(|(id, _)| id == leaf_id)
                    .ok_or(TransactionError::UnsupportedInventory)?;
                std::mem::swap(&mut slots[*local_slot], replacement);
            }
            for leaf in &leaves {
                let id = leaf.lock_id();
                if edits.iter().any(|(leaf_id, _, _, _, _, _)| *leaf_id == id) {
                    leaf.mark_dirty_if_container();
                }
            }
            Ok(())
        })?;
        if !edits.is_empty() {
            let self_touched: Vec<_> = edits
                .iter()
                .filter(|(_, _, is_self, _, _, _)| *is_self)
                .map(|(_, _, _, slot, _, _)| *slot)
                .collect();
            let other_touched: Vec<_> = edits
                .iter()
                .filter(|(_, _, is_self, _, _, _)| !*is_self)
                .map(|(_, _, _, slot, _, _)| *slot)
                .collect();
            if !self_touched.is_empty() {
                self.sync_changes(self_touched.into_iter());
            }
            if !other_touched.is_empty() {
                other.sync_changes(other_touched.into_iter());
            }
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

    /// Sets all items in this inventory from a list (writes prefix only; trailing slots stay untouched).
    pub async fn set_all_items(&self, items: Vec<Option<ItemStack>>) {
        for (slot, item) in items.into_iter().take(self.size()).enumerate() {
            self.set_slot(slot, unpack(item).await);
        }
    }

    /// Replaces every slot in this inventory from a list, clearing any trailing slots beyond `items.len()`.
    #[api(since = "0.3.0")]
    pub async fn replace_all_items(&self, items: Vec<Option<ItemStack>>) {
        let size = self.size();
        let mut iter = items.into_iter();
        for slot in 0..size {
            let stack = match iter.next().flatten() {
                Some(item) => {
                    let guard = item.lock().await;
                    if guard.is_empty() {
                        Stack::EMPTY.clone()
                    } else {
                        guard.clone()
                    }
                }
                None => Stack::EMPTY.clone(),
            };
            self.set_slot(slot, stack);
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
    async fn transfer_preserves_payment_when_chest_loot_is_pending() {
        let mut chest = ChestBlockEntity::new(pumpkin_util::math::position::BlockPos::ZERO);
        chest.loot_table = std::sync::Mutex::new(Some("minecraft:chests/simple_dungeon".into()));
        let destination = Inventory(InventoryProvider::Generic(Arc::new(chest)));
        let source = gui();
        let payment = Stack::new(1, &Item::EMERALD);
        source.set_slot(0, payment.clone());
        let transfer = InventoryTransfer {
            source_slot: 0,
            expected_source: Arc::new(Mutex::new(payment.clone())),
            destination_slot: 0,
            expected_destination: None,
            amount: 1,
        };
        assert_eq!(
            source.transfer_to(&destination, transfer).await,
            Err(TransactionError::UnsupportedInventory)
        );
        assert!(source.get_slot(0).are_equal(&payment));
        assert!(destination.get_slot(0).is_empty());
    }

    #[tokio::test]
    async fn chest_transactions_yield_to_menus_and_stop_after_removal() {
        let chest = Arc::new(ChestBlockEntity::new(
            pumpkin_util::math::position::BlockPos::ZERO,
        ));
        let storage: [Arc<dyn Storage>; 1] = [chest.clone()];
        let destination = Inventory(InventoryProvider::Generic(chest.clone()));
        let insert = || SlotChange {
            slot: 0,
            expected: None,
            replacement: snapshot(Stack::new(1, &Item::EMERALD)),
        };

        let interaction = pumpkin_inventory::transaction::begin_interaction(&storage);
        assert_eq!(
            destination.apply_checked(vec![insert()]).await,
            Err(TransactionError::Busy)
        );
        drop(interaction);
        chest.gate.mark_removed();
        assert_eq!(
            destination.apply_checked(vec![insert()]).await,
            Err(TransactionError::InventoryRemoved)
        );
        assert!(destination.get_slot(0).is_empty());
    }

    #[tokio::test]
    async fn checked_writes_reject_nested_shulker_boxes() {
        let destination = Inventory(InventoryProvider::Generic(Arc::new(
            ShulkerBoxBlockEntity::new(pumpkin_util::math::position::BlockPos::ZERO),
        )));
        let source = gui();
        let item = Stack::new(1, &Item::SHULKER_BOX);
        source.set_slot(0, item.clone());
        let insert = || SlotChange {
            slot: 0,
            expected: None,
            replacement: snapshot(item.clone()),
        };
        assert_eq!(
            destination.apply_checked(vec![insert()]).await,
            Err(TransactionError::InvalidStack)
        );
        let transfer = InventoryTransfer {
            source_slot: 0,
            expected_source: Arc::new(Mutex::new(item.clone())),
            destination_slot: 0,
            expected_destination: None,
            amount: 1,
        };
        assert_eq!(
            source.transfer_to(&destination, transfer).await,
            Err(TransactionError::InvalidStack)
        );
        assert!(source.get_slot(0).are_equal(&item));
        assert!(destination.get_slot(0).is_empty());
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

    #[tokio::test]
    async fn atomic_exchange_across_double_chest_and_plugin_storage_rolls_back_on_mismatch() {
        use pumpkin_util::math::position::BlockPos;

        let chest_a = Arc::new(ChestBlockEntity::new(BlockPos::ZERO));
        let chest_b = Arc::new(ChestBlockEntity::new(BlockPos::new(1, 0, 0)));
        let double = Inventory(InventoryProvider::Generic(DoubleInventory::new(
            chest_a.clone(),
            chest_b.clone(),
        )));
        let shop = Inventory::create(9);
        assert!(shop.is_some());
        let Some(shop) = shop else {
            return;
        };

        double.set_slot(30, Stack::new(5, &Item::EMERALD));
        shop.set_slot(0, Stack::new(1, &Item::DIAMOND_SWORD));

        // Wrong expected count on shop stock rejects the entire exchange, leaving emeralds untouched.
        assert_eq!(
            double
                .exchange(
                    &shop,
                    vec![
                        SlotChange {
                            slot: 30,
                            expected: snapshot(Stack::new(5, &Item::EMERALD)),
                            replacement: None,
                        },
                        SlotChange {
                            slot: 0,
                            expected: None,
                            replacement: snapshot(Stack::new(1, &Item::DIAMOND_SWORD)),
                        },
                    ],
                    vec![SlotChange {
                        slot: 0,
                        expected: snapshot(Stack::new(2, &Item::DIAMOND_SWORD)),
                        replacement: None,
                    }],
                    None,
                )
                .await,
            Err(TransactionError::Mismatch)
        );
        assert_eq!(double.get_slot(30).item_count, 5);
        assert!(double.get_slot(0).is_empty());
        assert_eq!(shop.get_slot(0).item_count, 1);

        // Matching snapshots commit both chests and shop atomically.
        assert_eq!(
            double
                .exchange(
                    &shop,
                    vec![
                        SlotChange {
                            slot: 30,
                            expected: snapshot(Stack::new(5, &Item::EMERALD)),
                            replacement: None,
                        },
                        SlotChange {
                            slot: 0,
                            expected: None,
                            replacement: snapshot(Stack::new(1, &Item::DIAMOND_SWORD)),
                        },
                    ],
                    vec![SlotChange {
                        slot: 0,
                        expected: snapshot(Stack::new(1, &Item::DIAMOND_SWORD)),
                        replacement: None,
                    }],
                    None,
                )
                .await,
            Ok(())
        );
        assert!(double.get_slot(30).is_empty());
        assert_eq!(double.get_slot(0).item, &Item::DIAMOND_SWORD);
        assert!(shop.get_slot(0).is_empty());
    }
}
