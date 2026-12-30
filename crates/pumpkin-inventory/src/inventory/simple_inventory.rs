use crate::inventory::{Clearable, Inventory};
use pumpkin_data::item_stack::ItemStack;
use std::any::Any;
use std::sync::RwLock;

pub struct SimpleInventory {
    pub stacks: RwLock<Vec<ItemStack>>,
    size: usize,
}

impl SimpleInventory {
    #[must_use]
    pub fn new(size: usize) -> Self {
        Self {
            stacks: RwLock::new(vec![ItemStack::EMPTY.clone(); size]),
            size,
        }
    }
}

impl Clearable for SimpleInventory {
    fn clear(&self) {
        let mut stacks = self
            .stacks
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        stacks.fill_with(|| ItemStack::EMPTY.clone());
    }
}

impl Inventory for SimpleInventory {
    fn size(&self) -> usize {
        self.size
    }

    fn is_empty(&self) -> bool {
        let stacks = self
            .stacks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        stacks.iter().all(ItemStack::is_empty)
    }

    fn get_stack(&self, slot: usize) -> ItemStack {
        let stacks = self
            .stacks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        stacks
            .get(slot)
            .cloned()
            .unwrap_or_else(|| ItemStack::EMPTY.clone())
    }

    fn remove_stack(&self, slot: usize) -> ItemStack {
        let mut stacks = self
            .stacks
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot < stacks.len() {
            std::mem::replace(&mut stacks[slot], ItemStack::EMPTY.clone())
        } else {
            ItemStack::EMPTY.clone()
        }
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
        let mut stacks = self
            .stacks
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot < stacks.len() && !stacks[slot].is_empty() && amount > 0 {
            stacks[slot].split(amount)
        } else {
            ItemStack::EMPTY.clone()
        }
    }

    fn set_stack(&self, slot: usize, stack: ItemStack) {
        let mut stacks = self
            .stacks
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot < stacks.len() {
            stacks[slot] = stack;
        }
    }

    fn update_stack(&self, slot: usize, update: &mut dyn FnMut(&mut ItemStack) -> bool) -> bool {
        crate::update_locked_stack(&self.stacks, slot, update)
    }

    fn update_pair(
        &self,
        first: usize,
        second: usize,
        update: &mut dyn FnMut(&mut ItemStack, &mut ItemStack) -> bool,
    ) -> bool {
        let mut items = self
            .stacks
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        items
            .get_disjoint_mut([first, second])
            .is_ok_and(|[a, b]| update(a, b))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
