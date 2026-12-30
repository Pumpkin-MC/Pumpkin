use pumpkin_data::block_state::PistonBehavior;
use pumpkin_data::data_component_impl::ContainerImpl;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use std::any::Any;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{array::from_fn, sync::Arc};

use crate::block::entities::BlockEntity;
use crate::block::viewer::{ViewerCountListener, ViewerCountTracker, ViewerCountTrackerExt};
use crate::entity::mob::shulker::ShulkerEntity;
use crate::world::{BlockFlags, World};
use crossbeam::atomic::AtomicCell;
use pumpkin_data::{FacingExt, block_properties::ShulkerBoxProperties};
use pumpkin_inventory::transaction::TransactionGate;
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
    pub dirty: AtomicBool,
    pub comparator_dirty: AtomicBool,
    pub gate: TransactionGate,
    // A drop listener must not reload the captured contents into another live box.
    pub(crate) loot_lock: std::sync::Mutex<()>,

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
        let mut shulker_box = Self {
            position,
            items: RwLock::new(from_fn(|_| ItemStack::EMPTY.clone())),
            dirty: AtomicBool::new(false),
            comparator_dirty: AtomicBool::new(false),
            gate: TransactionGate::default(),
            loot_lock: std::sync::Mutex::new(()),
            animation: AtomicCell::new(AnimationStatus::Closed),
            progress: AtomicCell::new(0.0),
            viewers: ViewerCountTracker::at(position),
            metadata: super::ContainerMetadata::from_nbt(nbt),
        };

        pumpkin_inventory::sync_read_items_from_nbt(
            nbt,
            shulker_box
                .items
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );

        shulker_box
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.write_inventory_nbt(nbt, true);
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
        self.mark_dirty();
    }

    fn get_lock(&self) -> Option<pumpkin_data::data_component_impl::LockImpl> {
        self.metadata.get_lock()
    }

    fn get_custom_name(&self) -> Option<pumpkin_util::text::TextComponent> {
        self.metadata.get_custom_name()
    }

    fn drops_for_creative_player(&self) -> bool {
        !self.is_empty()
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
        // TODO: this.world.emitGameEvent(player, GameEvent.CONTAINER_OPEN, this.pos);
    }

    fn on_container_close(&self, world: &Arc<World>, position: &BlockPos) {
        Self::play_sound(world, position, 0);
        // TODO: this.world.emitGameEvent(player, GameEvent.CONTAINER_CLOSE, this.pos);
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
            dirty: AtomicBool::new(false),
            comparator_dirty: AtomicBool::new(false),
            gate: TransactionGate::default(),
            loot_lock: std::sync::Mutex::new(()),
            animation: AtomicCell::new(AnimationStatus::Closed),
            progress: AtomicCell::new(0.0),
            viewers: ViewerCountTracker::at(position),
            metadata: super::ContainerMetadata::default(),
        }
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.animation.load() == AnimationStatus::Closed
    }

    pub(crate) fn trigger_event(&self, viewers: u8) {
        match viewers {
            0 => self.animation.store(AnimationStatus::Closing),
            1 => self.animation.store(AnimationStatus::Opening),
            _ => {}
        }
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

        world.play_sound(sound, SoundCategory::Blocks, &position.to_f64());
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
        self.dirty.store(true, Ordering::Relaxed);
        self.comparator_dirty.store(true, Ordering::Relaxed);
    }

    fn transaction_gates<'a>(&'a self, gates: &mut Vec<&'a TransactionGate>) {
        gates.push(&self.gate);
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
    use crate::{
        plugin::{
            BoxFuture, EventRwHandler,
            api::events::{EventPriority, block::block_drop_item::BlockDropItemEvent},
        },
        server::Server,
    };
    use pumpkin_data::{
        Block, data_component_impl::CustomNameImpl, dimension::Dimension, item::Item,
    };
    use pumpkin_world::world::BlockFlags;
    use std::sync::Arc;

    #[test]
    fn shulker_box_actor_builder() {
        let pos = BlockPos::new(4, 64, 4);
        let nbt = build_shulker_box_actor(pos, 1, Some("Box"));
        assert_eq!(nbt.get_string("id"), Some("ShulkerBox"));
        assert_eq!(nbt.get_byte("facing"), Some(1));
        assert_eq!(nbt.get_bool("isMovable"), Some(false));
        assert_eq!(nbt.get_string("CustomName"), Some("Box"));
    }

    type DropEdit = Box<dyn Fn(&ShulkerBoxBlockEntity, &mut Vec<ItemStack>) + Send + Sync>;

    /// Breaks a shulker box named "Box", holding a diamond and an emerald, while `edit` listens.
    async fn drops_with_listener(
        edit: DropEdit,
    ) -> Result<Vec<ItemStack>, Box<dyn std::error::Error>> {
        struct Listener(Arc<ShulkerBoxBlockEntity>, DropEdit);
        impl EventRwHandler<BlockDropItemEvent> for Listener {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut BlockDropItemEvent,
            ) -> BoxFuture<'a, ()> {
                (self.1)(&self.0, &mut event.items);
                Box::pin(std::future::ready(()))
            }
        }

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(4, 64, 4);
        world.level.loaded_chunks.insert(
            pos.chunk_position(),
            pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
        );
        world.set_block_state(
            &pos,
            Block::SHULKER_BOX.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let shulker = Arc::new(ShulkerBoxBlockEntity::new(pos));
        let mut named = ItemStack::new(1, &Item::SHULKER_BOX);
        named.set_custom_name("Box".to_string());
        shulker.apply_item_components(&named);
        shulker.set_stack(0, ItemStack::new(1, &Item::DIAMOND));
        shulker.set_stack(1, ItemStack::new(1, &Item::EMERALD));
        world.add_block_entity(shulker.clone());
        server.plugin_manager.register_blocking(
            Arc::new(Listener(shulker, edit)),
            EventPriority::Normal,
            None,
        );

        Ok(crate::block::finish_loot(
            &world,
            &Block::SHULKER_BOX,
            &pos,
            None,
            vec![ItemStack::new(1, &Item::SHULKER_BOX)],
            None,
        ))
    }

    fn contents(stack: &ItemStack) -> Vec<u16> {
        stack
            .get_data_component::<ContainerImpl>()
            .map_or_else(Vec::new, |container| {
                container
                    .items
                    .iter()
                    .map(|(_, item)| item.item.id)
                    .collect()
            })
    }

    fn name(stack: &ItemStack) -> Option<String> {
        stack
            .get_data_component::<CustomNameImpl>()
            .map(|name| name.name.clone().get_text())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn drop_reflects_inventory_changes_made_during_block_drop_event()
    -> Result<(), Box<dyn std::error::Error>> {
        let drops = drops_with_listener(Box::new(|shulker, _| {
            shulker.set_stack(0, ItemStack::EMPTY.clone());
        }))
        .await?;
        let drop = drops.first().ok_or("missing shulker drop")?;
        assert_eq!(contents(drop), [Item::EMERALD.id]);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn drop_listener_cannot_multiply_block_entity_data()
    -> Result<(), Box<dyn std::error::Error>> {
        let drops = drops_with_listener(Box::new(|_, items| {
            let copy = items[0].clone();
            items[0].item_count = 2;
            items.push(copy);
            let mut bonus = ItemStack::new(1, &Item::SHULKER_BOX);
            bonus.set_custom_name("Bonus".to_string());
            items.insert(0, bonus);
        }))
        .await?;
        let filled: Vec<_> = drops
            .iter()
            .filter(|stack| !contents(stack).is_empty())
            .map(|stack| (stack.item_count, name(stack)))
            .collect();
        assert_eq!(filled, [(1, Some("Box".to_string()))]);
        assert_eq!(drops.iter().map(|stack| stack.item_count).sum::<u8>(), 4);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn drop_listener_can_remove_the_stored_name() -> Result<(), Box<dyn std::error::Error>> {
        let drops = drops_with_listener(Box::new(|_, items| {
            if name(&items[0]).as_deref() == Some("Box") {
                items[0].remove_custom_name();
            }
        }))
        .await?;
        let drop = drops.first().ok_or("missing shulker drop")?;
        assert_eq!(name(drop), None);
        assert_eq!(contents(drop), [Item::DIAMOND.id, Item::EMERALD.id]);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn drop_listener_can_remove_the_stored_name_on_a_copy()
    -> Result<(), Box<dyn std::error::Error>> {
        let drops = drops_with_listener(Box::new(|_, items| {
            let mut copy = items[0].copy_with_count(1);
            copy.remove_custom_name();
            *items = vec![copy];
        }))
        .await?;
        let drop = drops.first().ok_or("missing shulker drop")?;
        assert_eq!(name(drop), None);
        assert_eq!(contents(drop), [Item::DIAMOND.id, Item::EMERALD.id]);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn drop_replacement_inherits_block_entity_data() -> Result<(), Box<dyn std::error::Error>>
    {
        let drops = drops_with_listener(Box::new(|_, items| {
            *items = vec![ItemStack::new(1, &Item::SHULKER_BOX)];
        }))
        .await?;
        let drop = drops.first().ok_or("missing shulker drop")?;
        assert_eq!(name(drop).as_deref(), Some("Box"));
        assert_eq!(contents(drop), [Item::DIAMOND.id, Item::EMERALD.id]);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn drop_listener_edits_survive_the_component_copy()
    -> Result<(), Box<dyn std::error::Error>> {
        let drops = drops_with_listener(Box::new(|_, items| {
            items[0].set_custom_name("Renamed".to_string());
        }))
        .await?;
        let drop = drops.first().ok_or("missing shulker drop")?;
        assert_eq!(name(drop).as_deref(), Some("Renamed"));
        assert_eq!(contents(drop), [Item::DIAMOND.id, Item::EMERALD.id]);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn name_only_bonus_does_not_strip_inventory_from_edited_drop()
    -> Result<(), Box<dyn std::error::Error>> {
        let drops = drops_with_listener(Box::new(|_, items| {
            items[0].set_custom_name("Renamed".to_string());
            let mut bonus = ItemStack::new(1, &Item::SHULKER_BOX);
            bonus.set_custom_name("Box".to_string());
            items.insert(0, bonus);
        }))
        .await?;
        let filled: Vec<_> = drops
            .iter()
            .filter(|stack| !contents(stack).is_empty())
            .map(|stack| (stack.item_count, name(stack), contents(stack)))
            .collect();
        assert_eq!(
            filled,
            [(
                1,
                Some("Renamed".to_string()),
                vec![Item::DIAMOND.id, Item::EMERALD.id],
            )]
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn matching_name_replacement_inherits_inventory() -> Result<(), Box<dyn std::error::Error>>
    {
        let drops = drops_with_listener(Box::new(|_, items| {
            let mut replacement = ItemStack::new(1, &Item::SHULKER_BOX);
            replacement.set_custom_name("Box".to_string());
            *items = vec![replacement];
        }))
        .await?;
        let drop = drops.first().ok_or("missing shulker drop")?;
        assert_eq!(name(drop).as_deref(), Some("Box"));
        assert_eq!(contents(drop), [Item::DIAMOND.id, Item::EMERALD.id]);
        Ok(())
    }
}
