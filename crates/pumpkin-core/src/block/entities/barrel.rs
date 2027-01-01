use pumpkin_data::block_properties::{BarrelLikeProperties, BlockProperties};
use pumpkin_data::data_component_impl::ContainerLootImpl;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{Block, FacingExt, item_stack::ItemStack};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::random::xoroshiro128::Xoroshiro;
use pumpkin_util::random::{RandomImpl, get_seed};
use std::any::Any;
use std::sync::{Mutex, MutexGuard, PoisonError, RwLock, Weak};
use std::{
    array::from_fn,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::block::blocks::chests::unpack_container_loot;
use crate::block::viewer::{ViewerCountListener, ViewerCountTracker, ViewerCountTrackerExt};
use crate::entity::player::Player;
use crate::plugin::api::events::world::loot_generate::LootGenerateEvent;
use crate::world::loot::place_items_in_slots;
use crate::world::{BlockFlags, World};
use pumpkin_inventory::{Clearable, Inventory, sync_write_items_to_nbt};

use super::BlockEntity;

#[derive(Default)]
struct BarrelLoot {
    pending: Option<ContainerLootImpl>,
    unpacking: Option<ContainerLootImpl>,
    removed_from: Option<Weak<World>>,
}

impl BarrelLoot {
    fn saved_table(&self) -> Option<&ContainerLootImpl> {
        self.pending.as_ref().or(self.unpacking.as_ref())
    }
}

pub struct BarrelBlockEntity {
    pub position: BlockPos,
    pub items: RwLock<[ItemStack; Self::INVENTORY_SIZE]>,
    pub dirty: AtomicBool,
    pub comparator_dirty: AtomicBool,

    // Viewer
    viewers: ViewerCountTracker,
    pub metadata: super::ContainerMetadata,
    loot: Mutex<BarrelLoot>,
    world: RwLock<Weak<World>>,
}

impl BlockEntity for BarrelBlockEntity {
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
        let mut barrel = Self {
            position,
            items: RwLock::new(from_fn(|_| ItemStack::EMPTY.clone())),
            dirty: AtomicBool::new(false),
            comparator_dirty: AtomicBool::new(false),
            viewers: ViewerCountTracker::at(position),
            metadata: super::ContainerMetadata::from_nbt(nbt),
            loot: Mutex::new(BarrelLoot {
                pending: nbt.get_string("LootTable").map(|key| ContainerLootImpl {
                    loot_table: key.to_owned(),
                    seed: nbt.get_long("LootTableSeed").unwrap_or(0),
                }),
                ..BarrelLoot::default()
            }),
            world: RwLock::new(Weak::new()),
        };

        if !barrel.has_loot_table() {
            pumpkin_inventory::sync_read_items_from_nbt(
                nbt,
                barrel
                    .items
                    .get_mut()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
        }

        barrel
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let items = self.items.read().unwrap_or_else(PoisonError::into_inner);
        if let Some(loot) = self.lock_loot().saved_table() {
            nbt.put_string("LootTable", loot.loot_table.clone());
            if loot.seed != 0 {
                nbt.put_long("LootTableSeed", loot.seed);
            }
        } else {
            nbt.put_list("Items", Vec::new());
            sync_write_items_to_nbt(&*items, nbt);
        }
        drop(items);
        self.metadata.write_nbt(nbt);
    }

    fn apply_item_components(&self, stack: &ItemStack) {
        self.metadata.apply_item_components(stack);
        let mut items = self.items.write().unwrap_or_else(PoisonError::into_inner);
        if let Some(loot) = stack.get_data_component::<ContainerLootImpl>() {
            self.lock_loot().pending = Some(loot.clone());
        }
        super::apply_container_items_to_slice(stack, &mut *items);
    }

    fn collect_item_components(&self, stack: &mut ItemStack) {
        self.metadata.collect_name_only(stack);
    }

    fn collect_pick_item_components(&self, stack: &mut ItemStack) {
        self.metadata.collect_item_components(stack);
        let items = self.items.read().unwrap_or_else(PoisonError::into_inner);
        if let Some(loot) = self.lock_loot().saved_table() {
            stack.set_data_component(loot.clone());
        }
        super::collect_container_items_from_slice(&*items, stack);
    }

    fn get_lock(&self) -> Option<pumpkin_data::data_component_impl::LockImpl> {
        self.metadata.get_lock()
    }

    fn get_custom_name(&self) -> Option<pumpkin_util::text::TextComponent> {
        self.metadata.get_custom_name()
    }

    fn viewer_tracker(&self) -> Option<&ViewerCountTracker> {
        Some(&self.viewers)
    }
    fn is_ticking(&self) -> bool {
        true
    }

    fn set_world(&self, world: Weak<World>) {
        *self
            .world
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = world;
    }

    fn has_loot_table(&self) -> bool {
        self.lock_loot().saved_table().is_some()
    }

    fn loot_table_key(&self) -> Option<String> {
        self.lock_loot()
            .saved_table()
            .map(|loot| loot.loot_table.clone())
    }

    fn unpack_loot_table_with(&self, generate: &mut dyn FnMut(String, i64) -> Vec<ItemStack>) {
        let pending = {
            let mut loot = self.lock_loot();
            if loot.unpacking.is_some() {
                return;
            }
            let Some(pending) = loot.pending.take() else {
                return;
            };
            // Claim the roll before firing plugins without hiding its table from saves.
            loot.unpacking = Some(pending.clone());
            pending
        };

        let generated = generate(pending.loot_table, pending.seed);
        let scatter_world = {
            let mut items = self.items.write().unwrap_or_else(PoisonError::into_inner);
            place_items_in_slots(&mut *items, generated, pending.seed);
            let mut loot = self.lock_loot();
            loot.unpacking = None;
            self.mark_dirty();
            loot.removed_from.as_ref().and_then(Weak::upgrade)
        };
        if let Some(world) = scatter_world {
            self.scatter_contents(&world);
        }
    }

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, _position: &BlockPos) {
        let has_loot = {
            let mut loot = self.lock_loot();
            if loot.removed_from.is_some() {
                return;
            }
            loot.removed_from = Some(Arc::downgrade(world));
            loot.saved_table().is_some()
        };
        if has_loot {
            // If the loot event caused this removal, its caller scatters after the roll.
            self.unpack_loot_table(world, None);
        } else {
            self.scatter_contents(world);
        }
    }

    fn tick(&self, world: &Arc<World>) {
        self.viewers
            .update_viewer_count::<Self>(self, world, &self.position);
    }

    fn get_inventory(self: Arc<Self>) -> Option<Arc<dyn Inventory>> {
        Some(self)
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
        if !self.has_loot_table()
            && let Ok(guard) = self.items.try_read()
        {
            sync_write_items_to_nbt(&*guard, &mut nbt);
        }
        Some(nbt)
    }

    fn bedrock_block_actor_data(
        &self,
        _state_id: pumpkin_data::BlockStateId,
    ) -> Option<NbtCompound> {
        Some(crate::block::entities::bedrock::build_container_actor(
            "Barrel",
            self.position,
            None,
        ))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl ViewerCountListener for BarrelBlockEntity {
    fn on_container_open(&self, world: &Arc<World>, _position: &BlockPos) {
        self.play_sound(world, Sound::BlockBarrelOpen);
        self.set_open(world, true);
    }

    fn on_container_close(&self, world: &Arc<World>, _position: &BlockPos) {
        self.play_sound(world, Sound::BlockBarrelClose);
        self.set_open(world, false);
    }
}

impl BarrelBlockEntity {
    pub const INVENTORY_SIZE: usize = 27;
    pub const ID: &'static str = "minecraft:barrel";

    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            items: RwLock::new(from_fn(|_| ItemStack::EMPTY.clone())),
            dirty: AtomicBool::new(false),
            comparator_dirty: AtomicBool::new(false),
            viewers: ViewerCountTracker::at(position),
            metadata: super::ContainerMetadata::default(),
            loot: Mutex::new(BarrelLoot::default()),
            world: RwLock::new(Weak::new()),
        }
    }

    fn lock_loot(&self) -> MutexGuard<'_, BarrelLoot> {
        self.loot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn unpack_loot_table(&self, world: &World, player: Option<&Player>) {
        unpack_container_loot(world, self, player, |key| {
            world.cancelled_by_plugin(|| LootGenerateEvent::new(key.to_owned()))
        });
    }

    fn scatter_contents(&self, world: &Arc<World>) {
        let items = {
            let mut items = self.items.write().unwrap_or_else(PoisonError::into_inner);
            std::mem::replace(&mut *items, from_fn(|_| ItemStack::EMPTY.clone()))
        };
        let pos = self.position.0.to_f64();
        for stack in items.into_iter().filter(|stack| !stack.is_empty()) {
            world.scatter_stack(pos.x, pos.y, pos.z, stack);
        }
    }

    fn unpack_on_access(&self) {
        if !self.has_loot_table() {
            return;
        }
        let world = self
            .world
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .upgrade();
        if let Some(world) = world {
            self.unpack_loot_table(&world, None);
        }
    }

    fn set_open(&self, world: &Arc<World>, open: bool) {
        let (block, state) = world.get_block_and_state(&self.position);
        if !BarrelLikeProperties::handles_block_id(block.id) {
            return;
        }
        let mut properties = BarrelLikeProperties::from_state_id(state.id);

        properties.open = open;

        world.set_block_state(
            &self.position,
            properties.to_state_id(&Block::BARREL),
            BlockFlags::NOTIFY_ALL,
        );
    }

    fn play_sound(&self, world: &Arc<World>, sound: Sound) {
        let mut rng = Xoroshiro::from_seed(get_seed());

        let (block, state) = world.get_block_and_state(&self.position);
        if !BarrelLikeProperties::handles_block_id(block.id) {
            return;
        }
        let properties = BarrelLikeProperties::from_state_id(state.id);
        let direction = properties.facing.to_block_direction().to_offset();
        let position = Vector3::new(
            self.position.0.x as f64 + 0.5 + direction.x as f64 / 2.0,
            self.position.0.y as f64 + 0.5 + direction.y as f64 / 2.0,
            self.position.0.z as f64 + 0.5 + direction.z as f64 / 2.0,
        );
        world.play_sound_fine(
            sound,
            SoundCategory::Blocks,
            &position,
            0.5,
            rng.next_f32() * 0.1 + 0.9,
        );
    }
}

impl Inventory for BarrelBlockEntity {
    fn size(&self) -> usize {
        Self::INVENTORY_SIZE
    }

    fn is_empty(&self) -> bool {
        self.unpack_on_access();
        let items = self
            .items
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        items.iter().all(ItemStack::is_empty)
    }

    fn get_stack(&self, slot: usize) -> ItemStack {
        self.unpack_on_access();
        let items = self
            .items
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        items[slot].clone()
    }

    fn remove_stack(&self, slot: usize) -> ItemStack {
        self.unpack_on_access();
        let mut items = self
            .items
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let removed = std::mem::replace(&mut items[slot], ItemStack::EMPTY.clone());
        self.mark_dirty();
        removed
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
        self.unpack_on_access();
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
        self.unpack_on_access();
        let mut items = self
            .items
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        items[slot] = stack;
        self.mark_dirty();
    }

    fn update_stack(&self, slot: usize, update: &mut dyn FnMut(&mut ItemStack) -> bool) -> bool {
        self.unpack_on_access();
        pumpkin_inventory::update_locked_stack(&self.items, slot, update)
    }

    fn change_viewers(&self, opening: bool, notify: &mut dyn FnMut(&ViewerCountTracker)) {
        self.viewers.change(opening, notify);
    }

    fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Relaxed);
        self.comparator_dirty.store(true, Ordering::Relaxed);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Clearable for BarrelBlockEntity {
    fn clear(&self) {
        let mut items = self
            .items
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        items.fill_with(|| ItemStack::EMPTY.clone());
        self.mark_dirty();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::item::Item;

    #[test]
    fn deferred_loot_is_saved_and_generated_once() {
        let pos = BlockPos::new(0, 64, 0);
        let mut original = NbtCompound::new();
        original.put_string(
            "LootTable",
            "minecraft:barrels/abandoned_camp_barrel".to_string(),
        );
        original.put_long("LootTableSeed", 42);
        let barrel = BarrelBlockEntity::from_nbt(&original, pos);
        assert!(barrel.has_loot_table());
        let mut picked = ItemStack::new(1, &Item::BARREL);
        barrel.collect_pick_item_components(&mut picked);
        let loot = picked
            .get_data_component::<pumpkin_data::data_component_impl::ContainerLootImpl>()
            .expect("pending loot on picked barrel");
        assert_eq!(loot.loot_table, "minecraft:barrels/abandoned_camp_barrel");
        assert_eq!(loot.seed, 42);

        let mut saved = NbtCompound::new();
        barrel.write_nbt(&mut saved);
        assert_eq!(
            saved.get_string("LootTable"),
            Some("minecraft:barrels/abandoned_camp_barrel")
        );
        assert_eq!(saved.get_long("LootTableSeed"), Some(42));
        let barrel = BarrelBlockEntity::from_nbt(&saved, pos);
        let mut calls = 0;
        barrel.unpack_loot_table_with(&mut |key, seed| {
            calls += 1;
            assert_eq!(key, "minecraft:barrels/abandoned_camp_barrel");
            assert_eq!(seed, 42);
            let mut during_unpack = NbtCompound::new();
            barrel.write_nbt(&mut during_unpack);
            assert_eq!(
                during_unpack.get_string("LootTable"),
                Some("minecraft:barrels/abandoned_camp_barrel")
            );
            assert_eq!(during_unpack.get_long("LootTableSeed"), Some(42));
            vec![ItemStack::new(1, &Item::DIAMOND)]
        });
        barrel.unpack_loot_table_with(&mut |_, _| {
            calls += 1;
            Vec::new()
        });
        assert_eq!(calls, 1);
        assert!(!barrel.has_loot_table());
        assert!(
            (0..BarrelBlockEntity::INVENTORY_SIZE)
                .any(|slot| barrel.get_stack(slot).item.id == Item::DIAMOND.id)
        );

        let mut saved = NbtCompound::new();
        barrel.write_nbt(&mut saved);
        assert!(saved.get_string("LootTable").is_none());
        let loaded = BarrelBlockEntity::from_nbt(&saved, pos);
        assert!(
            (0..BarrelBlockEntity::INVENTORY_SIZE)
                .any(|slot| loaded.get_stack(slot).item.id == Item::DIAMOND.id)
        );
    }

    #[tokio::test]
    async fn accessing_a_barrel_generates_abandoned_camp_loot() {
        let folder = tempfile::tempdir().expect("test directory");
        let world = crate::entity::ai::test_support::world(&folder);
        let mut nbt = NbtCompound::new();
        nbt.put_string(
            "LootTable",
            "minecraft:barrels/abandoned_camp_barrel".to_string(),
        );
        nbt.put_long("LootTableSeed", 42);
        let barrel = BarrelBlockEntity::from_nbt(&nbt, BlockPos::new(0, 64, 0));
        barrel.set_world(Arc::downgrade(&world));

        // Hoppers and other inventory consumers read slots without opening a menu.
        let _ = barrel.get_stack(0);
        assert!(!barrel.has_loot_table());
        assert!(
            (0..BarrelBlockEntity::INVENTORY_SIZE).any(|slot| !barrel.get_stack(slot).is_empty())
        );
        world.level.shutdown().await;
    }
}
