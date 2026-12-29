/// Implements the `BlockEntity` trait for chest-like block entities.
/// Parameters:
/// - $`struct_name`: The type of the chest struct (e.g., `ChestBlockEntity`)
/// - $`resource_id`: The resource location string (e.g., "minecraft:chest")
#[macro_export]
macro_rules! impl_block_entity_for_chest {
    ($struct_name:ty) => {
        impl $crate::block::entities::BlockEntity for $struct_name {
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
                // Read deferred loot-table fields first.
                let loot_table_key = nbt.get_string("LootTable").map(|s| s.to_string());
                let loot_table_seed = nbt.get_long("LootTableSeed").unwrap_or(0);

                let mut chest = Self {
                    position,
                    items: std::sync::RwLock::new(std::array::from_fn(|_| {
                        ItemStack::EMPTY.clone()
                    })),
                    dirty: std::sync::atomic::AtomicBool::new(false),
                    comparator_dirty: std::sync::atomic::AtomicBool::new(false),
                    viewers: $crate::block::viewer::ViewerCountTracker::at(position),
                    loot_table: StdMutex::new(loot_table_key),
                    loot_table_seed,
                    loot_gate: $crate::world::loot::LootUnpackGate::default(),
                    metadata: $crate::block::entities::ContainerMetadata::from_nbt(nbt),
                };

                // Only read saved items when there is no pending loot table.
                let has_loot_table = chest
                    .loot_table
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_some();
                if !has_loot_table {
                    pumpkin_inventory::sync_read_items_from_nbt(
                        nbt,
                        chest
                            .items
                            .get_mut()
                            .unwrap_or_else(std::sync::PoisonError::into_inner),
                    );
                }

                chest
            }

            fn write_nbt(&self, nbt: &mut pumpkin_nbt::compound::NbtCompound) {
                use pumpkin_inventory::Inventory;

                self.loot_gate.wait();
                let loot_table_key = {
                    let guard = self
                        .loot_table
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    guard.clone()
                };

                if let Some(key) = loot_table_key {
                    // Persist deferred loot: write the key and seed; skip items.
                    nbt.put_string("LootTable", key);
                    if self.loot_table_seed != 0 {
                        nbt.put_long("LootTableSeed", self.loot_table_seed);
                    }
                } else {
                    // Loot has already been generated, so persist the actual items.
                    self.write_inventory_nbt(nbt, true);
                }
                self.metadata.write_nbt(nbt);
            }

            fn viewer_tracker(&self) -> Option<&$crate::block::viewer::ViewerCountTracker> {
                Some(&self.viewers)
            }
            fn is_ticking(&self) -> bool {
                true
            }

            fn tick(&self, world: &Arc<$crate::world::World>) {
                $crate::block::viewer::ViewerCountTrackerExt::update_viewer_count::<$struct_name>(
                    &self.viewers,
                    self,
                    world,
                    &self.position,
                );
            }

            fn get_inventory(self: Arc<Self>) -> Option<Arc<dyn pumpkin_inventory::Inventory>> {
                Some(self)
            }

            fn is_comparator_dirty(&self) -> bool {
                self.comparator_dirty
                    .load(std::sync::atomic::Ordering::Relaxed)
            }

            fn clear_comparator_dirty(&self) {
                self.comparator_dirty
                    .store(false, std::sync::atomic::Ordering::Relaxed);
            }

            fn is_dirty(&self) -> bool {
                self.dirty.load(std::sync::atomic::Ordering::Relaxed)
            }

            fn clear_dirty(&self) {
                self.dirty
                    .store(false, std::sync::atomic::Ordering::Relaxed);
            }

            fn chunk_data_nbt(&self) -> Option<pumpkin_nbt::compound::NbtCompound> {
                let mut nbt = pumpkin_nbt::compound::NbtCompound::new();
                self.loot_gate.wait();
                let has_loot_table = self
                    .loot_table
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_some();
                if !has_loot_table {
                    if let Ok(items) = self.items.try_read() {
                        pumpkin_inventory::sync_write_items_to_nbt(&*items, &mut nbt);
                    }
                }
                Some(nbt)
            }

            fn bedrock_block_actor_data(
                &self,
                state_id: pumpkin_data::BlockStateId,
            ) -> Option<pumpkin_nbt::compound::NbtCompound> {
                $crate::block::entities::chest_like_block_entity::build_chest_actor(
                    self.position,
                    state_id,
                    None,
                )
            }

            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn unpack_loot_table_with(
                &self,
                generate: &mut dyn FnMut(String, i64) -> Vec<ItemStack>,
            ) {
                if $crate::world::loot::unpack_loot_fields_with_gate(
                    &self.loot_table,
                    self.loot_table_seed,
                    &self.items,
                    &self.loot_gate,
                    generate,
                )
                .is_some()
                {
                    pumpkin_inventory::Inventory::mark_dirty(self);
                }
            }

            fn loot_table_key(&self) -> Option<String> {
                self.loot_table
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
            }

            fn has_loot_table(&self) -> bool {
                self.loot_table
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_some()
            }

            fn loot_unpack_gate(&self) -> Option<&$crate::world::loot::LootUnpackGate> {
                Some(&self.loot_gate)
            }

            fn apply_item_components(&self, stack: &ItemStack) {
                self.loot_gate.wait();
                self.metadata.apply_item_components(stack);
                if let Some(loot) = stack
                    .get_data_component::<pumpkin_data::data_component_impl::ContainerLootImpl>()
                {
                    *self
                        .loot_table
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                        Some(loot.loot_table.clone());
                }
                let mut items = self
                    .items
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                $crate::block::entities::apply_container_items_to_slice(stack, &mut *items);
            }

            fn collect_item_components(&self, stack: &mut ItemStack) {
                self.metadata.collect_name_only(stack);
            }

            fn collect_pick_item_components(&self, stack: &mut ItemStack) {
                self.loot_gate.wait();
                self.metadata.collect_item_components(stack);
                let items = self
                    .items
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                $crate::block::entities::collect_container_items_from_slice(&*items, stack);
            }

            fn get_lock(&self) -> Option<pumpkin_data::data_component_impl::LockImpl> {
                self.metadata.get_lock()
            }

            fn get_custom_name(&self) -> Option<pumpkin_util::text::TextComponent> {
                self.metadata.get_custom_name()
            }
        }
    };
}

/// Implements the Inventory trait for chest-like block entities.
#[macro_export]
macro_rules! impl_inventory_for_chest {
    ($struct_name:ty) => {
        impl pumpkin_inventory::Inventory for $struct_name {
            fn size(&self) -> usize {
                Self::INVENTORY_SIZE
            }

            fn is_empty(&self) -> bool {
                self.loot_gate.wait();
                let items = self
                    .items
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                items.iter().all(|s| s.is_empty())
            }

            fn get_stack(&self, slot: usize) -> ItemStack {
                self.loot_gate.wait();
                let items = self
                    .items
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                items[slot].clone()
            }

            fn remove_stack(&self, slot: usize) -> ItemStack {
                self.loot_gate.wait();
                let mut items = self
                    .items
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let removed = std::mem::replace(&mut items[slot], ItemStack::EMPTY.clone());
                self.mark_dirty();
                removed
            }

            fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
                self.loot_gate.wait();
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
                self.loot_gate.wait();
                let mut items = self
                    .items
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                items[slot] = stack;
                self.mark_dirty();
            }

            fn update_stack(
                &self,
                slot: usize,
                update: &mut dyn FnMut(&mut ItemStack) -> bool,
            ) -> bool {
                self.loot_gate.wait();
                pumpkin_inventory::update_locked_stack(&self.items, slot, update)
            }

            fn change_viewers(
                &self,
                opening: bool,
                notify: &mut dyn FnMut(&$crate::block::viewer::ViewerCountTracker),
            ) {
                self.viewers.change(opening, notify);
            }

            fn mark_dirty(&self) {
                self.dirty.store(true, std::sync::atomic::Ordering::Relaxed);
                self.comparator_dirty
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }

            fn as_any(&self) -> &dyn std::any::Any {
                self
            }
        }
    };
}

/// Implements the Clearable trait for chest-like block entities.
#[macro_export]
macro_rules! impl_clearable_for_chest {
    ($struct_name:ty) => {
        impl pumpkin_inventory::Clearable for $struct_name {
            fn clear(&self) {
                self.loot_gate.wait();
                let mut items = self
                    .items
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                items.fill_with(|| ItemStack::EMPTY.clone());
                <$struct_name as pumpkin_inventory::Inventory>::mark_dirty(self);
            }
        }
    };
}

/// Implements the `ViewerCountListener` trait for chest-like block entities.
///
/// The behavior is controlled by the `EMITS_REDSTONE` constant on the struct.
/// When `EMITS_REDSTONE` is true, updates neighbors for redstone signals when viewer count changes.
#[macro_export]
macro_rules! impl_viewer_count_listener_for_chest {
    ($struct_name:ty) => {
        impl $crate::block::viewer::ViewerCountListener for $struct_name {
            fn on_container_open(
                &self,
                world: &Arc<$crate::world::World>,
                _position: &pumpkin_util::math::position::BlockPos,
            ) {
                self.play_sound(world, true);
            }

            fn on_container_close(
                &self,
                world: &Arc<$crate::world::World>,
                _position: &pumpkin_util::math::position::BlockPos,
            ) {
                self.play_sound(world, false);
            }

            fn on_viewer_count_update(
                &self,
                world: &Arc<$crate::world::World>,
                position: &pumpkin_util::math::position::BlockPos,
                old: u16,
                new: u16,
            ) {
                // Trigger block animation
                world.add_synced_block_event(
                    *position,
                    world.get_block(position),
                    Self::LID_ANIMATION_EVENT_TYPE,
                    new as u8,
                );

                // Update neighbors for redstone signal when viewer count changes
                // This is controlled by the EMITS_REDSTONE constant on the struct
                if Self::EMITS_REDSTONE && old != new {
                    // Update direct neighbors
                    world.update_neighbors(position, None);

                    // Also update neighbors of the block below (strongly powered block)
                    // This ensures redstone components adjacent to the block below are notified
                    let below_pos = position.down();
                    world.update_neighbors(&below_pos, None);
                }
            }
        }
    };
}

/// Implements helper methods for chest-like block entities.
///
/// Includes the `play_sound` method which handles sound positioning for single and double chests,
/// as well as `new()` and `get_viewer_count()` methods.
#[macro_export]
macro_rules! impl_chest_helper_methods {
    ($struct_name:ty, $block:expr) => {
        impl $struct_name {
            /// Returns the number of players currently viewing this chest
            pub fn get_viewer_count(&self) -> u16 {
                self.viewers.get_viewer_count()
            }

            #[must_use]
            pub fn new(position: pumpkin_util::math::position::BlockPos) -> Self {
                use std::array::from_fn;
                use std::sync::Mutex as StdMutex;
                use std::sync::RwLock;
                use std::sync::atomic::AtomicBool;

                Self {
                    position,
                    items: RwLock::new(from_fn(|_| ItemStack::EMPTY.clone())),
                    dirty: AtomicBool::new(false),
                    comparator_dirty: AtomicBool::new(false),
                    viewers: $crate::block::viewer::ViewerCountTracker::at(position),
                    loot_table: StdMutex::new(None),
                    loot_table_seed: 0,
                    loot_gate: $crate::world::loot::LootUnpackGate::default(),
                    metadata: $crate::block::entities::ContainerMetadata::default(),
                }
            }

            fn play_sound(&self, world: &Arc<$crate::world::World>, open: bool) {
                let mut rng = pumpkin_util::random::xoroshiro128::Xoroshiro::from_seed(
                    pumpkin_util::random::get_seed(),
                );

                let (block, state) = world.get_block_and_state(&self.position);
                // `ChestLikeProperties` also covers the copper chest variants, which this entity
                // does not represent, so compare against the exact block this entity belongs to.
                if block.id != $block.id {
                    return;
                }
                let properties =
                    pumpkin_data::block_properties::ChestLikeProperties::from_state_id(state.id);
                let position = match properties.r#type {
                    pumpkin_data::block_properties::ChestType::Left => return,
                    pumpkin_data::block_properties::ChestType::Single => {
                        pumpkin_util::math::vector3::Vector3::new(
                            self.position.0.x as f64 + 0.5,
                            self.position.0.y as f64 + 0.5,
                            self.position.0.z as f64 + 0.5,
                        )
                    }
                    pumpkin_data::block_properties::ChestType::Right => {
                        let direction = pumpkin_data::HorizontalFacingExt::to_block_direction(
                            &properties.facing.rotate_counter_clockwise(),
                        )
                        .to_offset();
                        pumpkin_util::math::vector3::Vector3::new(
                            self.position.0.x as f64 + 0.5 + direction.x as f64 * 0.5,
                            self.position.0.y as f64 + 0.5,
                            self.position.0.z as f64 + 0.5 + direction.z as f64 * 0.5,
                        )
                    }
                };

                let sound = if pumpkin_data::tag::Block::MINECRAFT_COPPER_CHESTS
                    .built_in_ids()
                    .contains(&block.id.as_u16())
                {
                    $crate::block::blocks::chests::CopperChestBlock::get_hinge_sound(block, open)
                } else if open {
                    pumpkin_data::sound::Sound::BlockChestOpen
                } else {
                    pumpkin_data::sound::Sound::BlockChestClose
                };

                world.play_sound_fine(
                    sound,
                    pumpkin_data::sound::SoundCategory::Blocks,
                    &position,
                    0.5,
                    pumpkin_util::random::RandomImpl::next_f32(&mut rng) * 0.1 + 0.9,
                );
                let bedrock_sound = if open { "chest.open" } else { "chest.closed" };
                world.play_bedrock_level_sound(bedrock_sound, &position, 0);
            }
        }
    };
}

/// Builds the Bedrock block-actor NBT for chests and trapped chests with double-chest pairing.
#[must_use]
pub fn build_chest_actor(
    position: pumpkin_util::math::position::BlockPos,
    state_id: pumpkin_data::BlockStateId,
    custom_name: Option<&str>,
) -> Option<pumpkin_nbt::compound::NbtCompound> {
    use pumpkin_data::{
        BlockState,
        block_properties::{ChestLikeProperties, ChestType},
        tag::Taggable,
    };

    let (block, _) = BlockState::from_id_with_block(state_id);
    if !block.has_built_in_tag(&pumpkin_data::tag::Block::C_CHESTS_WOODEN)
        && !block.has_built_in_tag(&pumpkin_data::tag::Block::MINECRAFT_COPPER_CHESTS)
    {
        return None;
    }

    let mut builder =
        super::bedrock::BedrockBlockActorBuilder::new("Chest", position).custom_name(custom_name);

    let properties = ChestLikeProperties::from_state_id(state_id);
    if properties.r#type != ChestType::Single {
        let direction = if properties.r#type == ChestType::Left {
            properties.facing.rotate_clockwise()
        } else {
            properties.facing.rotate_counter_clockwise()
        };
        let pair = position.offset(direction.to_offset());
        builder = builder
            .put_int("pairx", pair.0.x)
            .put_int("pairz", pair.0.z);
        if properties.r#type == ChestType::Right {
            builder = builder.put_bool("pairlead", true);
        }
    }

    Some(builder.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::Block;
    use pumpkin_util::math::position::BlockPos;

    #[test]
    fn chest_actor_builder() {
        let pos = BlockPos::new(7, 64, 7);
        let single = build_chest_actor(pos, Block::CHEST.default_state.id, None).expect("chest");
        assert_eq!(single.get_string("id"), Some("Chest"));
        assert_eq!(single.get_bool("isMovable"), Some(true));
        assert!(single.get_int("pairx").is_none());
    }

    #[test]
    fn unpack_preserves_items_inserted_during_generation() {
        use crate::block::entities::BlockEntity;
        use crate::block::entities::chest::ChestBlockEntity;
        use pumpkin_data::item::Item;
        use pumpkin_data::item_stack::ItemStack;
        use pumpkin_inventory::Inventory;

        let chest = ChestBlockEntity::new(BlockPos::new(0, 64, 0));
        *chest
            .loot_table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some("minecraft:chests/simple_dungeon".into());
        chest.unpack_loot_table_with(&mut |_key, _seed| {
            // Generation runs with neither lock held, so a concurrent insert can happen here.
            assert!(chest.items.try_write().is_ok());
            assert!(chest.loot_table.try_lock().is_ok());
            chest.set_stack(0, ItemStack::new(1, &Item::DIAMOND));
            vec![
                ItemStack::new(1, &Item::STONE),
                ItemStack::new(1, &Item::DIRT),
            ]
        });
        assert_eq!(chest.get_stack(0).item.id, Item::DIAMOND.id);
        let placed: Vec<_> = (1..ChestBlockEntity::INVENTORY_SIZE)
            .filter_map(|slot| {
                let stack = chest.get_stack(slot);
                (!stack.is_empty()).then_some(stack.item.id)
            })
            .collect();
        assert_eq!(placed.len(), 2);
        assert!(placed.contains(&Item::STONE.id));
        assert!(placed.contains(&Item::DIRT.id));
        assert!(
            chest
                .loot_table
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_none()
        );

        chest.unpack_loot_table_with(&mut |_key, _seed| vec![ItemStack::new(1, &Item::GOLD_INGOT)]);
        assert_eq!(chest.get_stack(0).item.id, Item::DIAMOND.id);
        assert!(
            (0..ChestBlockEntity::INVENTORY_SIZE)
                .all(|slot| chest.get_stack(slot).item.id != Item::GOLD_INGOT.id)
        );
    }
}
