use std::{
    any::Any,
    array::from_fn,
    sync::{
        Arc, OnceLock, RwLock, Weak,
        atomic::{AtomicBool, AtomicI32, Ordering},
    },
};

use pumpkin_data::{
    Block,
    block_properties::ChiseledBookshelfLikeProperties,
    game_event::GameEvent,
    item_stack::ItemStack,
    tag::{self, Taggable},
};
use pumpkin_inventory::{Clearable, Inventory, sync_read_items_from_nbt, sync_write_items_to_nbt};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use tracing::error;

use crate::{
    block::entities::BlockEntity,
    world::{BlockFlags, World, game_event::GameEventContext},
};

pub struct ChiseledBookshelfBlockEntity {
    pub position: BlockPos,
    world: OnceLock<Weak<World>>,
    items: RwLock<[ItemStack; Self::INVENTORY_SIZE]>,
    pub last_interacted_slot: AtomicI32,
    dirty: AtomicBool,
    comparator_dirty: AtomicBool,
}

const DEFAULT_LAST_INTERACTED_SLOT: i32 = -1;
const LAST_INTERACTED_SLOT: &str = "last_interacted_slot";

impl BlockEntity for ChiseledBookshelfBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        let mut bookshelf = Self::new(position);
        sync_read_items_from_nbt(
            nbt,
            bookshelf
                .items
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        *bookshelf.last_interacted_slot.get_mut() = nbt
            .get_numeric_int(LAST_INTERACTED_SLOT)
            .unwrap_or(DEFAULT_LAST_INTERACTED_SLOT);
        bookshelf
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let items = self
            .items
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if items.iter().all(ItemStack::is_empty) {
            nbt.put_list("Items", Vec::new());
        } else {
            sync_write_items_to_nbt(items.as_slice(), nbt);
        }
        nbt.put_int(
            LAST_INTERACTED_SLOT,
            self.last_interacted_slot.load(Ordering::Relaxed),
        );
    }

    fn get_inventory(self: Arc<Self>) -> Option<Arc<dyn Inventory>> {
        Some(self as Arc<dyn Inventory>)
    }

    fn is_comparator_dirty(&self) -> bool {
        self.comparator_dirty.load(Ordering::Relaxed)
    }

    fn clear_comparator_dirty(&self) {
        self.comparator_dirty.store(false, Ordering::Relaxed);
    }

    fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Relaxed)
    }

    fn clear_dirty(&self) {
        self.dirty.store(false, Ordering::Relaxed);
    }

    fn bedrock_block_actor_data(
        &self,
        _state_id: pumpkin_data::BlockStateId,
    ) -> Option<NbtCompound> {
        let items = self.items.try_read().ok()?;
        Some(
            super::bedrock::BedrockBlockActorBuilder::new("ChiseledBookshelf", self.position)
                .put_list(
                    "Items",
                    super::bedrock::build_bedrock_slot_items(items.as_slice()),
                )
                .put_int(
                    "LastInteractedSlot",
                    self.last_interacted_slot.load(Ordering::Relaxed),
                )
                .finish(),
        )
    }

    fn set_world(&self, world: Weak<World>) {
        let _ = self.world.set(world);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn apply_item_components(&self, stack: &ItemStack) {
        let mut items = self
            .items
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        items.fill_with(|| ItemStack::EMPTY.clone());
        super::apply_container_items_to_slice(stack, &mut *items);
        self.mark_dirty();
    }

    fn remove_components_from_tag(&self, nbt: &mut NbtCompound) {
        nbt.child_tags.remove("Items");
    }

    fn collect_pick_item_components(&self, stack: &mut ItemStack) {
        let items = self
            .items
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        super::collect_container_items_from_slice(&*items, stack);
    }
}

impl ChiseledBookshelfBlockEntity {
    pub const INVENTORY_SIZE: usize = 6;
    pub const ID: &'static str = "minecraft:chiseled_bookshelf";

    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            world: OnceLock::new(),
            items: RwLock::new(from_fn(|_| ItemStack::EMPTY.clone())),
            last_interacted_slot: AtomicI32::new(DEFAULT_LAST_INTERACTED_SLOT),
            dirty: AtomicBool::new(false),
            comparator_dirty: AtomicBool::new(false),
        }
    }

    pub(crate) fn accepts_item_type(stack: &ItemStack) -> bool {
        stack
            .get_item()
            .has_tag(&tag::Item::MINECRAFT_BOOKSHELF_BOOKS)
    }

    fn update_state(&self, slot: usize) {
        self.last_interacted_slot
            .store(slot as i32, Ordering::Relaxed);
        self.dirty.store(true, Ordering::Relaxed);
        let Some(world) = self.world.get().and_then(Weak::upgrade) else {
            return;
        };
        let Some(entity) = world.get_live_block_entity(&self.position) else {
            return;
        };
        if !std::ptr::addr_eq(entity.as_any(), self) {
            return;
        }
        let (block, state) = world.get_block_and_state(&self.position);
        if block != &Block::CHISELED_BOOKSHELF {
            return;
        }
        let mut properties = ChiseledBookshelfLikeProperties::from_state_id(state.id);
        {
            let items = self
                .items
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            properties.slot_0_occupied = !items[0].is_empty();
            properties.slot_1_occupied = !items[1].is_empty();
            properties.slot_2_occupied = !items[2].is_empty();
            properties.slot_3_occupied = !items[3].is_empty();
            properties.slot_4_occupied = !items[4].is_empty();
            properties.slot_5_occupied = !items[5].is_empty();
        };
        let updated = properties.to_state_id(block);
        world.set_block_state(&self.position, updated, BlockFlags::NOTIFY_ALL);
        world.emit_game_event_with_context(
            GameEvent::BlockChange.name(),
            self.position.to_centered_f64(),
            &GameEventContext::new(None, Some(updated.to_state())),
        );
        world.update_block_entity(&entity);
    }
}

impl Inventory for ChiseledBookshelfBlockEntity {
    fn size(&self) -> usize {
        Self::INVENTORY_SIZE
    }

    fn is_empty(&self) -> bool {
        let items = self
            .items
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        items.iter().all(ItemStack::is_empty)
    }

    fn get_stack(&self, slot: usize) -> ItemStack {
        let items = self
            .items
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        items
            .get(slot)
            .cloned()
            .unwrap_or_else(|| ItemStack::EMPTY.clone())
    }

    fn remove_stack(&self, slot: usize) -> ItemStack {
        let mut removed = ItemStack::EMPTY.clone();
        self.update_stack(slot, &mut |current| {
            removed = std::mem::replace(current, ItemStack::EMPTY.clone());
            !removed.is_empty()
        });
        removed
    }

    fn remove_stack_specific(&self, slot: usize, _amount: u8) -> ItemStack {
        self.remove_stack(slot)
    }

    fn set_stack(&self, slot: usize, stack: ItemStack) {
        if Self::accepts_item_type(&stack) {
            let mut book = stack;
            self.update_stack(slot, &mut |current| {
                std::mem::swap(current, &mut book);
                true
            });
        } else if stack.is_empty() {
            self.remove_stack(slot);
        }
    }

    fn get_max_count_per_stack(&self) -> u8 {
        1
    }

    fn is_valid_slot_for(&self, slot: usize, stack: &ItemStack) -> bool {
        slot < Self::INVENTORY_SIZE
            && Self::accepts_item_type(stack)
            && self.get_stack(slot).is_empty()
    }

    fn can_transfer_to(
        &self,
        hopper_inventory: &dyn Inventory,
        _slot: usize,
        stack: &ItemStack,
    ) -> bool {
        (0..hopper_inventory.size()).any(|i| {
            let dst = hopper_inventory.get_stack(i);
            dst.is_empty()
                || (dst.are_items_and_components_equal(stack)
                    && dst.item_count.saturating_add(stack.item_count)
                        <= hopper_inventory
                            .get_max_count_per_stack()
                            .min(dst.get_max_stack_size()))
        })
    }

    fn update_stack(&self, slot: usize, update: &mut dyn FnMut(&mut ItemStack) -> bool) -> bool {
        if slot >= Self::INVENTORY_SIZE {
            error!("Expected bookshelf slot 0-5, got {slot}");
            return false;
        }
        let changed = pumpkin_inventory::update_locked_stack(&self.items, slot, update);
        if changed {
            self.update_state(slot);
        }
        changed
    }

    fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Relaxed);
        self.comparator_dirty.store(true, Ordering::Relaxed);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Clearable for ChiseledBookshelfBlockEntity {
    fn clear(&self) {
        let mut items = self
            .items
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        items.fill_with(|| ItemStack::EMPTY.clone());
        self.dirty.store(true, Ordering::Relaxed);
    }
}
