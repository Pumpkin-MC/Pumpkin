use pumpkin_data::BlockDirection;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use std::any::Any;
use std::{
    hash::{Hash, Hasher},
    sync::Arc,
};

pub trait Inventory: Send + Sync + Clearable {
    fn size(&self) -> usize;

    fn is_empty(&self) -> bool;

    fn get_stack(&self, slot: usize) -> ItemStack;

    fn remove_stack(&self, slot: usize) -> ItemStack;

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack;

    fn set_stack(&self, slot: usize, stack: ItemStack);

    /// Runs `update` on one slot and writes the result back when it returns `true`. `false` for a
    /// slot outside the inventory.
    ///
    /// The caller marks the inventory dirty afterwards.
    ///
    /// The default reads and writes separately and can lose a parallel write. Inventories behind
    /// one lock override it with [`crate::update_locked_stack`].
    fn update_stack(&self, slot: usize, update: &mut dyn FnMut(&mut ItemStack) -> bool) -> bool {
        if slot >= self.size() {
            return false;
        }
        let mut stack = self.get_stack(slot);
        let changed = update(&mut stack);
        if changed {
            self.set_stack(slot, stack);
        }
        changed
    }

    /// Apply a transfer within a single inventory without re-entering its lock.
    /// Unsupported inventories reject the transfer without calling the closure.
    fn update_pair(
        &self,
        _first: usize,
        _second: usize,
        _update: &mut dyn FnMut(&mut ItemStack, &mut ItemStack) -> bool,
    ) -> bool {
        false
    }

    fn on_open(&self) {
        self.change_viewers(true, &mut |_| {});
    }
    fn on_close(&self) {
        self.change_viewers(false, &mut |_| {});
    }

    /// Reports first-open and last-close transitions for each half of a container.
    fn change_viewers(&self, _opening: bool, _notify: &mut dyn FnMut(&crate::ViewerCountTracker)) {}

    fn count(&self, item: &Item) -> u8 {
        let mut count = 0;

        for i in 0..self.size() {
            let stack = self.get_stack(i);
            if stack.get_item().id == item.id {
                count += stack.item_count;
            }
        }

        count
    }

    fn contains_any_predicate(&self, predicate: &(dyn Fn(&ItemStack) -> bool + Sync)) -> bool {
        for i in 0..self.size() {
            let stack = self.get_stack(i);
            if predicate(&stack) {
                return true;
            }
        }

        false
    }

    fn contains_any(&self, items: &[Item]) -> bool {
        self.contains_any_predicate(&|stack| !stack.is_empty() && items.contains(stack.get_item()))
    }

    fn write_inventory_nbt(&self, nbt: &mut NbtCompound, include_empty: bool) {
        let mut slots = Vec::new();
        let size = self.size();

        for i in 0..size {
            let stack = self.get_stack(i);

            if let Some(mut item_compound) = stack.to_nbt() {
                item_compound.put_byte("Slot", i as i8);
                slots.push(NbtTag::Compound(item_compound));
            }
        }

        if include_empty || !slots.is_empty() {
            nbt.put("Items", NbtTag::List(slots));
        }
    }

    fn get_max_count_per_stack(&self) -> u8 {
        99
    }

    fn mark_dirty(&self) {}

    /// Marks the inventory for saving after a failed transfer put its item back.
    ///
    /// Override it when `mark_dirty` has side effects vanilla skips while restoring a count.
    fn mark_restored(&self) {
        self.mark_dirty();
    }

    fn read_data(&self, nbt: &NbtCompound, stacks: &mut [ItemStack]) {
        sync_read_items_from_nbt(nbt, stacks);
    }

    fn is_valid_slot_for(&self, _slot: usize, _stack: &ItemStack) -> bool {
        true
    }

    fn can_transfer_to(
        &self,
        _hopper_inventory: &dyn Inventory,
        _slot: usize,
        _stack: &ItemStack,
    ) -> bool {
        true
    }

    fn is_sided(&self) -> bool {
        false
    }

    fn get_slots_for_face(&self, _direction: BlockDirection) -> &'static [usize] {
        &[]
    }

    fn can_place_item_through_face(
        &self,
        slot: usize,
        stack: &ItemStack,
        _direction: Option<BlockDirection>,
    ) -> bool {
        self.is_valid_slot_for(slot, stack)
    }

    fn can_take_item_through_face(
        &self,
        _slot: usize,
        _stack: &ItemStack,
        _direction: BlockDirection,
    ) -> bool {
        true
    }

    fn as_any(&self) -> &dyn Any;
}

pub trait Clearable {
    fn clear(&self);
}

pub fn sync_read_items_from_nbt(nbt: &NbtCompound, stacks: &mut [ItemStack]) {
    if let Some(inventory_list) = nbt.get_list("Items") {
        for tag in inventory_list {
            if let Some(item_compound) = tag.extract_compound() {
                let slot = match item_compound.get_numeric_byte("Slot") {
                    Some(slot) => usize::from(slot as u8),
                    None if item_compound.get("Slot").is_none() => 0,
                    None => continue,
                };
                if slot < stacks.len()
                    && let Some(item_stack) = ItemStack::read_item_stack(item_compound)
                {
                    stacks[slot] = item_stack;
                }
            }
        }
    }
}

pub fn sync_write_items_to_nbt(items: &[ItemStack], nbt: &mut NbtCompound) {
    let mut slots = Vec::new();
    for (i, stack) in items.iter().enumerate() {
        if let Some(mut item_nbt) = stack.to_nbt() {
            item_nbt.put_byte("Slot", i as i8);
            slots.push(NbtTag::Compound(item_nbt));
        }
    }
    if !slots.is_empty() {
        nbt.put_list("Items", slots);
    }
}

pub struct ComparableInventory(pub Arc<dyn Inventory>);

impl PartialEq for ComparableInventory {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for ComparableInventory {}

impl Hash for ComparableInventory {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let ptr = Arc::as_ptr(&self.0);
        ptr.hash(state);
    }
}
