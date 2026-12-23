use crate::block::entities::BlockEntity;
use crate::block::entities::BlockEntityChanges;
use crate::world::{World, game_event::GameEventContext};
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_inventory::{Clearable, Inventory};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use std::any::Any;
use std::array::from_fn;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock, Weak};

pub struct ShelfBlockEntity {
    pub position: BlockPos,
    pub items: RwLock<[ItemStack; Self::INVENTORY_SIZE]>,
    pub align_items_to_bottom: AtomicBool,
    pub changes: BlockEntityChanges,
    world: OnceLock<Weak<World>>,
}

impl BlockEntity for ShelfBlockEntity {
    fn set_world(&self, world: Weak<World>) {
        let _ = self.world.set(world);
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.write_inventory_nbt(nbt, true);
        nbt.put_bool(
            "align_items_to_bottom",
            self.align_items_to_bottom.load(Ordering::Relaxed),
        );
    }

    fn from_nbt(nbt: &pumpkin_nbt::compound::NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        let mut shelf = Self::new(position);
        *shelf.align_items_to_bottom.get_mut() = nbt
            .get_numeric_byte("align_items_to_bottom")
            .is_some_and(|value| value != 0);
        pumpkin_inventory::sync_read_items_from_nbt(
            nbt,
            shelf
                .items
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );

        shelf
    }

    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn get_inventory(self: Arc<Self>) -> Option<Arc<dyn Inventory>> {
        Some(self)
    }

    fn set_changed(&self, _world: &Arc<World>) {
        self.mark_dirty();
    }

    fn changes(&self) -> Option<&BlockEntityChanges> {
        Some(&self.changes)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn bedrock_block_actor_data(
        &self,
        _state_id: pumpkin_data::BlockStateId,
    ) -> Option<NbtCompound> {
        let items = self.items.try_read().ok()?;
        Some(
            super::bedrock::BedrockBlockActorBuilder::new("Shelf", self.position)
                .put_list(
                    "Items",
                    super::bedrock::build_bedrock_slot_items(items.as_slice()),
                )
                .put_bool(
                    "align_items_to_bottom",
                    self.align_items_to_bottom.load(Ordering::Relaxed),
                )
                .finish(),
        )
    }

    fn apply_item_components(&self, stack: &ItemStack) {
        let mut items = self
            .items
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        items.fill_with(|| ItemStack::EMPTY.clone());
        super::apply_container_items_to_slice(stack, &mut *items);
    }

    fn collect_pick_item_components(&self, stack: &mut ItemStack) {
        let items = self
            .items
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        stack.set_data_component(super::container_contents(&*items));
    }

    fn remove_components_from_tag(&self, nbt: &mut NbtCompound) {
        nbt.child_tags.remove("Items");
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl ShelfBlockEntity {
    pub const INVENTORY_SIZE: usize = 3;
    pub const ID: &'static str = "minecraft:shelf";

    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            items: RwLock::new(from_fn(|_| ItemStack::EMPTY.clone())),
            align_items_to_bottom: AtomicBool::new(false),
            changes: BlockEntityChanges::new(),
            world: OnceLock::new(),
        }
    }

    fn max_stack_size(&self, stack: &ItemStack) -> u8 {
        self.get_max_count_per_stack()
            .min(stack.get_max_stack_size())
    }

    pub(crate) fn limit_stack_size(&self, stack: &mut ItemStack) {
        stack.item_count = stack.item_count.min(self.max_stack_size(stack));
    }

    /// Vanilla `ShelfBlockEntity.swapItemNoUpdate`.
    pub fn swap_item_no_update(&self, slot: usize, mut held_item_stack: ItemStack) -> ItemStack {
        self.limit_stack_size(&mut held_item_stack);
        let mut items = self
            .items
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::replace(&mut items[slot], held_item_stack)
    }

    /// Vanilla `ShelfBlockEntity.setChanged(@Nullable Holder<GameEvent>)`.
    pub fn mark_dirty_with_event(&self, event: Option<GameEvent>) {
        // The comparators are updated below, not by the flush.
        self.changes.mark_unsaved();
        if let Some(world) = self.world.get().and_then(Weak::upgrade) {
            let state = world.get_block_state(&self.position);
            world.update_neighbour_for_output_signal(&self.position, state.id.to_block());
            if let Some(event) = event {
                world.emit_game_event_with_context(
                    event.name(),
                    self.position.to_centered_f64(),
                    &GameEventContext::new(None, Some(state)),
                );
            }
            world.register_block_change(self.position, world.get_block_state_id(&self.position));
        }
    }
}

impl Inventory for ShelfBlockEntity {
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
        items[slot].clone()
    }

    fn remove_stack(&self, slot: usize) -> ItemStack {
        self.swap_item_no_update(slot, ItemStack::EMPTY.clone())
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
        let res = {
            let mut items = self
                .items
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            pumpkin_inventory::split_stack_slice(&mut *items, slot, amount)
        };
        if !res.is_empty() {
            self.mark_dirty();
        }
        res
    }

    fn set_stack(&self, slot: usize, stack: ItemStack) {
        self.swap_item_no_update(slot, stack);
        self.mark_dirty();
    }

    fn is_valid_slot_for(&self, slot: usize, stack: &ItemStack) -> bool {
        let items = self
            .items
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        items.get(slot).is_some_and(|current| {
            current.is_empty() || current.item_count < self.max_stack_size(stack)
        })
    }

    fn update_stack(&self, slot: usize, update: &mut dyn FnMut(&mut ItemStack) -> bool) -> bool {
        let mut was_empty = false;
        let changed = pumpkin_inventory::update_locked_stack(&self.items, slot, &mut |stack| {
            was_empty = stack.is_empty();
            if !update(stack) {
                return false;
            }
            if was_empty {
                self.limit_stack_size(stack);
            }
            true
        });
        // An insertion into an empty slot calls setItem before the hopper's own setChanged.
        if changed && was_empty {
            self.mark_dirty();
        }
        changed
    }

    fn mark_dirty(&self) {
        self.mark_dirty_with_event(Some(GameEvent::BlockActivate));
    }

    /// Vanilla only calls `setItem` for an emptied slot, `update_stack` already covers that.
    fn mark_restored(&self) {
        self.changes.mark_unsaved();
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Clearable for ShelfBlockEntity {
    fn clear(&self) {
        self.items
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .fill_with(|| ItemStack::EMPTY.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::{data_component_impl::ContainerImpl, item::Item};

    #[test]
    fn picked_shelf_keeps_items_in_components_only() -> Result<(), &'static str> {
        let mut nbt = NbtCompound::new();
        let mut item = ItemStack::new(6, &Item::EMERALD)
            .to_nbt()
            .ok_or("missing item")?;
        item.put_int("Slot", 2);
        nbt.put_list("Items", vec![pumpkin_nbt::tag::NbtTag::Compound(item)]);
        nbt.put_int("align_items_to_bottom", 1);
        let shelf = ShelfBlockEntity::from_nbt(&nbt, BlockPos::new(0, 0, 0));
        let mut pick = ItemStack::new(1, &Item::OAK_SHELF);
        shelf.collect_pick_item_components(&mut pick);
        shelf.remove_components_from_tag(&mut nbt);
        assert!(nbt.get("Items").is_none());
        let contents = pick
            .get_data_component::<ContainerImpl>()
            .ok_or("missing container")?;
        assert_eq!(contents.items[0].0, 2);
        assert_eq!(contents.items[0].1.item_count, 6);
        shelf.apply_item_components(&ItemStack::new(1, &Item::OAK_SHELF));
        let update = shelf.update_packet_nbt().ok_or("missing shelf update")?;
        assert_eq!(update.get_bool("align_items_to_bottom"), Some(true));
        assert!(matches!(update.get_list("Items"), Some([])));
        shelf.apply_item_components(&pick);
        assert_eq!(shelf.get_stack(2).item_count, 6);
        Ok(())
    }

    #[test]
    fn shelf_swap_limits_stacks_without_triggering_updates() {
        let shelf = ShelfBlockEntity::new(BlockPos::new(0, 0, 0));
        let pearls = ItemStack::new(25, &Item::ENDER_PEARL);
        shelf.swap_item_no_update(0, pearls.clone());
        assert_eq!(shelf.get_stack(0).item_count, 16);
        assert!(!shelf.is_valid_slot_for(0, &pearls));
        assert!(shelf.remove_stack_specific(1, 1).is_empty());
        assert!(!shelf.is_dirty());
        shelf.remove_stack_specific(0, 1);
        assert!(shelf.is_dirty());
        assert!(shelf.is_valid_slot_for(0, &pearls));
    }
}
