use crate::block::entities::BlockEntityChanges;
use pumpkin_data::block_state::PistonBehavior;
use pumpkin_data::data_component_impl::{ContainerImpl, ContainerLootImpl};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::random::{RandomImpl, get_seed, xoroshiro128::Xoroshiro};
use std::any::Any;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, PoisonError, RwLock};
use std::{array::from_fn, sync::Arc};

use crate::block::entities::BlockEntity;
use crate::block::viewer::{ViewerCountListener, ViewerCountTracker, ViewerCountTrackerExt};
use crate::entity::mob::shulker::ShulkerEntity;
use crate::world::loot::unpack_loot_into_slots;
use crate::world::{BlockFlags, World};
use crossbeam::atomic::AtomicCell;
use pumpkin_data::{BlockDirection, FacingExt, block_properties::ShulkerBoxProperties};
use pumpkin_inventory::{Clearable, Inventory, sync_write_items_to_nbt};

#[derive(Clone, Copy, PartialEq, Eq)]
enum AnimationStatus {
    Closed,
    Opening,
    Opened,
    Closing,
}

pub struct ShulkerBoxBlockEntity {
    animation: AtomicCell<AnimationStatus>,
    progress: AtomicCell<f32>,
    pub position: BlockPos,
    pub items: RwLock<[ItemStack; Self::INVENTORY_SIZE]>,
    pub changes: BlockEntityChanges,
    loot_table: Mutex<Option<String>>,
    loot_table_seed: AtomicI64,

    // Viewer
    pub viewers: ViewerCountTracker,
    pub metadata: super::ContainerMetadata,
}

impl BlockEntity for ShulkerBoxBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn from_nbt(nbt: &pumpkin_nbt::compound::NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        let loot_table = nbt.get_string("LootTable").map(ToString::to_string);
        let has_loot_table = loot_table.is_some();
        let mut shulker_box = Self {
            loot_table: Mutex::new(loot_table),
            loot_table_seed: AtomicI64::new(nbt.get_numeric_long("LootTableSeed").unwrap_or(0)),
            metadata: super::ContainerMetadata::from_nbt(nbt),
            ..Self::new(position)
        };

        if !has_loot_table {
            pumpkin_inventory::sync_read_items_from_nbt(
                nbt,
                shulker_box
                    .items
                    .get_mut()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
        }

        shulker_box
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        if let Some(key) = self.loot_table_key() {
            nbt.put_string("LootTable", key);
            let seed = self.loot_table_seed.load(Ordering::Relaxed);
            if seed != 0 {
                nbt.put_long("LootTableSeed", seed);
            }
        } else {
            self.write_inventory_nbt(nbt, false);
        }
        self.metadata.write_nbt(nbt);
    }

    fn viewer_tracker(&self) -> Option<&ViewerCountTracker> {
        Some(&self.viewers)
    }
    fn is_ticking(&self) -> bool {
        true
    }

    fn tick(&self, world: &Arc<World>) {
        self.update_animation(world);
        self.viewers
            .update_viewer_count::<Self>(self, world, &self.position);
    }

    fn on_block_replaced(self: Arc<Self>, _world: &Arc<World>, _position: &BlockPos) {
        // Shulker boxes retain items when broken
    }

    fn set_removed(&self, world: &World) {
        world.open_shulker_boxes.untrack(&self.position);
    }

    fn get_inventory(self: Arc<Self>) -> Option<Arc<dyn Inventory>> {
        Some(self)
    }

    fn collect_item_components(&self, stack: &mut ItemStack) {
        self.metadata.collect_item_components(stack);
        let items = self
            .items
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let contents: Vec<(u8, ItemStack)> = items
            .iter()
            .enumerate()
            .filter(|(_, item)| !item.is_empty())
            .map(|(slot, item)| (slot as u8, item.clone()))
            .collect();

        if !contents.is_empty() {
            stack.set_data_component(ContainerImpl { items: contents });
        }
        if let Some(loot_table) = self.loot_table_key() {
            stack.set_data_component(ContainerLootImpl {
                loot_table,
                seed: self.loot_table_seed.load(Ordering::Relaxed),
            });
        }
    }

    fn remove_components_from_tag(&self, nbt: &mut NbtCompound) {
        for key in ["CustomName", "lock", "Items", "LootTable", "LootTableSeed"] {
            nbt.child_tags.remove(key);
        }
    }

    fn apply_item_components(&self, stack: &ItemStack) {
        self.metadata.apply_item_components(stack);
        if let Some(container) = stack.get_data_component::<ContainerImpl>() {
            let mut items = self
                .items
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);

            for (slot, item) in &container.items {
                if let Some(target) = items.get_mut(*slot as usize) {
                    *target = item.clone();
                }
            }
        }
        if let Some(loot) = stack.get_data_component::<ContainerLootImpl>() {
            let mut loot_table = self
                .loot_table
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            self.loot_table_seed.store(loot.seed, Ordering::Relaxed);
            *loot_table = Some(loot.loot_table.clone());
        }
        self.mark_dirty();
    }

    fn get_lock(&self) -> Option<pumpkin_data::data_component_impl::LockImpl> {
        self.metadata.get_lock()
    }

    fn get_custom_name(&self) -> Option<pumpkin_util::text::TextComponent> {
        self.metadata.get_custom_name()
    }

    fn unpack_loot_table_with(&self, generate: &mut dyn FnMut(String, i64) -> Vec<ItemStack>) {
        let seed = self.loot_table_seed.load(Ordering::Relaxed);
        if unpack_loot_into_slots(&self.loot_table, seed, &self.items, generate).is_some() {
            self.mark_dirty();
        }
    }

    fn loot_table_key(&self) -> Option<String> {
        self.loot_table
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn has_loot_table(&self) -> bool {
        self.loot_table
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    fn changes(&self) -> Option<&BlockEntityChanges> {
        Some(&self.changes)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        if let Ok(items) = self.items.try_read() {
            sync_write_items_to_nbt(items.as_slice(), &mut nbt);
        }
        Some(nbt)
    }

    fn bedrock_block_actor_data(
        &self,
        state_id: pumpkin_data::BlockStateId,
    ) -> Option<NbtCompound> {
        let facing =
            match pumpkin_data::block_properties::ShulkerBoxProperties::from_state_id(state_id)
                .facing
            {
                pumpkin_data::block_properties::Facing::Down => 0,
                pumpkin_data::block_properties::Facing::Up => 1,
                pumpkin_data::block_properties::Facing::North => 2,
                pumpkin_data::block_properties::Facing::South => 3,
                pumpkin_data::block_properties::Facing::West => 4,
                pumpkin_data::block_properties::Facing::East => 5,
            };
        Some(build_shulker_box_actor(self.position, facing, None))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl ViewerCountListener for ShulkerBoxBlockEntity {
    fn on_container_open(&self, world: &Arc<World>, position: &BlockPos) {
        Self::play_sound(world, position, 1);
    }

    fn on_container_close(&self, world: &Arc<World>, position: &BlockPos) {
        Self::play_sound(world, position, 0);
    }

    fn on_viewer_count_update(&self, world: &Arc<World>, position: &BlockPos, old: u16, new: u16) {
        // Viewer changes are batched per tick. Both sides need the first open event.
        let block = world.get_block(position);
        if old == 0 && new > 1 {
            world.add_synced_block_event(*position, block, Self::OPEN_ANIMATION_EVENT_TYPE, 1);
        }
        let count = u8::try_from(new).unwrap_or(u8::MAX);
        world.add_synced_block_event(*position, block, Self::OPEN_ANIMATION_EVENT_TYPE, count);
    }
}

impl ShulkerBoxBlockEntity {
    pub const INVENTORY_SIZE: usize = 27;
    pub const OPEN_ANIMATION_EVENT_TYPE: u8 = 1;
    pub const ID: &'static str = "minecraft:shulker_box";

    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            items: RwLock::new(from_fn(|_| ItemStack::EMPTY.clone())),
            changes: BlockEntityChanges::new(),
            loot_table: Mutex::new(None),
            loot_table_seed: AtomicI64::new(0),
            animation: AtomicCell::new(AnimationStatus::Closed),
            progress: AtomicCell::new(0.0),
            viewers: ViewerCountTracker::at(position),
            metadata: super::ContainerMetadata::default(),
        }
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.animation.load() == AnimationStatus::Closed
    }

    /// Vanilla `getBoundingBox`, block-local.
    pub(crate) fn bounding_box(&self, facing: BlockDirection) -> BoundingBox {
        let lid_height = 0.5 * self.progress.load();
        ShulkerEntity::progress_aabb(1.0, facing, -1.0, lid_height, Vector3::new(0.5, 0.0, 0.5))
    }

    pub(crate) fn trigger_event(&self, world: &World, viewers: u8) {
        match viewers {
            0 => self.animation.store(AnimationStatus::Closing),
            1 => self.animation.store(AnimationStatus::Opening),
            _ => return,
        }
        world.open_shulker_boxes.track(self.position);
    }

    fn update_animation(&self, world: &Arc<World>) {
        const STEP: f32 = 0.1;
        const PUSH_MARGIN: f64 = 0.01;
        let opening = match self.animation.load() {
            AnimationStatus::Opening => true,
            AnimationStatus::Closing => false,
            _ => return,
        };
        let old = self.progress.load();
        let progress = if opening {
            (old + STEP).min(1.0)
        } else {
            (old - STEP).max(0.0)
        };
        self.progress.store(progress);
        let finished = if opening {
            progress == 1.0
        } else {
            progress == 0.0
        };
        if finished {
            self.animation.store(if opening {
                AnimationStatus::Opened
            } else {
                AnimationStatus::Closed
            });
            if !opening {
                world.open_shulker_boxes.untrack(&self.position);
            }
        }
        let (block, state) = world.get_block_and_state(&self.position);
        if !pumpkin_data::tag::Block::MINECRAFT_SHULKER_BOXES
            .built_in_ids()
            .contains(&block.id.as_u16())
        {
            return;
        }
        if finished || (opening && old == 0.0) || (!opening && old == 1.0) {
            world
                .block_registry
                .update_neighbors(world, &self.position, BlockFlags::NOTIFY_ALL);
            world.update_neighbors_at(&self.position, block, None);
        }
        if opening {
            let direction = ShulkerBoxProperties::from_state_id(state.id)
                .facing
                .to_block_direction();
            // Vanilla sweeps the full progress delta even though the lid extends only half a block.
            let area =
                ShulkerEntity::progress_aabb(1.0, direction, old, progress, self.position.to_f64());
            let size = area.max - area.min;
            let motion = direction.to_offset().to_f64().multiply(
                size.x + PUSH_MARGIN,
                size.y + PUSH_MARGIN,
                size.z + PUSH_MARGIN,
            );
            for other in world.get_all_at_box(&area) {
                if other.is_spectator() || other.piston_push_reaction() == PistonBehavior::Ignore {
                    continue;
                }
                if let Some(shulker) = other.cast_any().downcast_ref::<ShulkerEntity>() {
                    shulker.teleport_somewhere();
                } else {
                    other.move_by_shulker(other.as_ref(), motion);
                }
            }
        }
    }

    pub fn update_viewers(&self, world: &Arc<World>) {
        let viewer_count = self.viewers.current.load(Ordering::Relaxed);
        Self::play_sound(world, &self.position, i32::from(viewer_count));
    }

    fn play_sound(world: &World, position: &BlockPos, viewer_count: i32) {
        let sound = if viewer_count > 0 {
            Sound::BlockShulkerBoxOpen
        } else {
            Sound::BlockShulkerBoxClose
        };

        let mut rng = Xoroshiro::from_seed(get_seed());
        world.play_sound_fine(
            sound,
            SoundCategory::Blocks,
            &position.to_centered_f64(),
            0.5,
            rng.next_f32() * 0.1 + 0.9,
        );
    }
}

const SHULKER_SLOTS: [usize; ShulkerBoxBlockEntity::INVENTORY_SIZE] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
    26,
];

impl Inventory for ShulkerBoxBlockEntity {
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
        let mut items = self
            .items
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let removed = std::mem::replace(&mut items[slot], ItemStack::EMPTY.clone());
        self.mark_dirty();
        removed
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
        let mut items = self
            .items
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let res = if !items[slot].is_empty() && amount > 0 {
            items[slot].split(amount)
        } else {
            ItemStack::EMPTY.clone()
        };
        self.mark_dirty();
        res
    }

    fn set_stack(&self, slot: usize, stack: ItemStack) {
        let mut items = self
            .items
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        items[slot] = stack;
        self.mark_dirty();
    }

    fn update_stack(&self, slot: usize, update: &mut dyn FnMut(&mut ItemStack) -> bool) -> bool {
        pumpkin_inventory::update_locked_stack(&self.items, slot, update)
    }

    fn is_valid_slot_for(&self, _slot: usize, stack: &ItemStack) -> bool {
        // Vanilla `Item.canFitInsideContainerItems` goes by the block's class, not by the tag.
        !pumpkin_data::tag::Item::MINECRAFT_SHULKER_BOXES
            .built_in_ids()
            .contains(&stack.item.id)
    }

    fn is_sided(&self) -> bool {
        true
    }

    fn get_slots_for_face(&self, _direction: pumpkin_data::BlockDirection) -> &'static [usize] {
        &SHULKER_SLOTS
    }

    fn change_viewers(&self, opening: bool, notify: &mut dyn FnMut(&ViewerCountTracker)) {
        self.viewers.change(opening, notify);
    }

    fn mark_dirty(&self) {
        self.changes.mark_changed();
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Clearable for ShulkerBoxBlockEntity {
    fn clear(&self) {
        let mut items = self
            .items
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        items.fill_with(|| ItemStack::EMPTY.clone());
        self.mark_dirty();
    }
}

/// Builds the Bedrock block-actor NBT for shulker boxes.
#[must_use]
pub fn build_shulker_box_actor(
    position: BlockPos,
    facing: u8,
    custom_name: Option<&str>,
) -> NbtCompound {
    super::bedrock::BedrockBlockActorBuilder::new("ShulkerBox", position)
        .movable(false)
        .custom_name(custom_name)
        .put_byte("facing", facing as i8)
        .finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shulker_box_actor_builder() {
        let pos = BlockPos::new(4, 64, 4);
        let nbt = build_shulker_box_actor(pos, 1, Some("Box"));
        assert_eq!(nbt.get_string("id"), Some("ShulkerBox"));
        assert_eq!(nbt.get_byte("facing"), Some(1));
        assert_eq!(nbt.get_bool("isMovable"), Some(false));
        assert_eq!(nbt.get_string("CustomName"), Some("Box"));
    }
}
