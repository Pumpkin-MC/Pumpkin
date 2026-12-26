use super::BlockEntity;
use crate::plugin::api::events::world::loot_generate::LootGenerateEvent;
use crate::world::World;
use crate::world::loot::{LootContextParameters, generate_loot_with_optional_seed};
use pumpkin_data::data_component_impl::{
    BlockEntityDataImpl, ContainerLootImpl, DataComponentImpl, PotDecorationsImpl,
};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_inventory::{Clearable, Inventory};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::math::position::BlockPos;
use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock, Weak};

pub struct DecoratedPotBlockEntity {
    pub position: BlockPos,
    pub decorations: Mutex<PotDecorationsImpl>,
    world: OnceLock<Weak<World>>,
    items: RwLock<[ItemStack; 1]>,
    pub last_wobble: Mutex<Option<(i64, u8)>>,
    pub loot_table: Mutex<Option<String>>,
    pub loot_table_seed: AtomicI64,
    rolling_loot: AtomicBool,
    pub dirty: AtomicBool,
    pub comparator_dirty: AtomicBool,
    // Transitions under the item lock before replacement scatters the contents.
    retiring: AtomicBool,
}

impl BlockEntity for DecoratedPotBlockEntity {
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
        let decorations = nbt
            .get("sherds")
            .and_then(PotDecorationsImpl::read_data)
            .unwrap_or(PotDecorationsImpl::EMPTY);
        let loot_table = nbt.get_string("LootTable").map(ToString::to_string);
        let loot_table_seed = nbt.get_numeric_long("LootTableSeed").unwrap_or(0);
        let item = if loot_table.is_some() {
            None
        } else {
            nbt.get_compound("item")
                .and_then(ItemStack::read_item_stack)
                .filter(|s| !s.is_empty())
        };
        Self {
            decorations: Mutex::new(decorations),
            items: RwLock::new([item.unwrap_or_else(|| ItemStack::EMPTY.clone())]),
            loot_table: Mutex::new(loot_table),
            loot_table_seed: AtomicI64::new(loot_table_seed),
            ..Self::new(position)
        }
    }

    fn set_world(&self, world: Weak<World>) {
        let _ = self.world.set(world);
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let decorations = self.get_decorations();
        if !decorations.is_empty() {
            nbt.put("sherds", decorations.write_data());
        }
        if let Some(key) = self.loot_table_key() {
            nbt.put_string("LootTable", key);
            let seed = self.loot_table_seed.load(Ordering::Relaxed);
            if seed != 0 {
                nbt.put_long("LootTableSeed", seed);
            }
        } else if let Some(item) =
            self.items.read().unwrap_or_else(PoisonError::into_inner)[0].to_nbt()
        {
            nbt.put_compound("item", item);
        }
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
        let tags = self.decorations.lock().ok().map(|dec| {
            [&dec.back, &dec.left, &dec.right, &dec.front]
                .into_iter()
                .map(|side| {
                    let name = side.as_ref().map_or_else(
                        || "minecraft:brick".to_string(),
                        |s| format!("minecraft:{}", s.item.registry_key),
                    );
                    NbtTag::String(name.into())
                })
                .collect::<Vec<_>>()
        });
        Some(build_decorated_pot_actor(self.position, tags.as_deref()))
    }

    fn collect_item_components(&self, stack: &mut ItemStack) {
        stack.set_data_component(self.get_decorations());
    }

    fn collect_clone_item_components(&self, stack: &mut ItemStack) {
        self.collect_item_components(stack);
    }

    fn collect_pick_item_components(&self, stack: &mut ItemStack) {
        self.collect_item_components(stack);
        // Ctrl+Pick captures the NBT before collecting components. A roll can finish in between.
        if stack
            .get_data_component::<BlockEntityDataImpl>()
            .is_some_and(|data| data.nbt.has("LootTable"))
        {
            stack.set_data_component(super::container_contents(&[]));
            return;
        }
        let items = self.items.read().unwrap_or_else(PoisonError::into_inner);
        stack.set_data_component(super::container_contents(&*items));
    }

    fn remove_components_from_tag(&self, nbt: &mut NbtCompound) {
        nbt.child_tags.remove("sherds");
        nbt.child_tags.remove("item");
    }

    fn apply_item_components(&self, stack: &ItemStack) {
        *self
            .decorations
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = stack
            .get_data_component::<PotDecorationsImpl>()
            .cloned()
            .unwrap_or(PotDecorationsImpl::EMPTY);
        if let Some(loot) = stack.get_data_component::<ContainerLootImpl>() {
            let mut table = self
                .loot_table
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            self.loot_table_seed.store(loot.seed, Ordering::Relaxed);
            *table = Some(loot.loot_table.clone());
        }
        let mut items = self.items.write().unwrap_or_else(PoisonError::into_inner);
        items[0] = ItemStack::EMPTY.clone();
        super::apply_container_items_to_slice(stack, &mut *items);
    }

    fn set_changed(&self, world: &Arc<World>) {
        if let Some(entity) = world.get_block_entity(&self.position) {
            world.update_block_entity(&entity);
            world.update_neighbour_for_output_signal(
                &self.position,
                &pumpkin_data::Block::DECORATED_POT,
            );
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

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, _position: &BlockPos) {
        self.retire();
        self.unpack_loot_table_in(world);
        self.scatter_contents(world);
    }

    fn get_inventory(self: Arc<Self>) -> Option<Arc<dyn Inventory>> {
        Some(self)
    }

    fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Relaxed)
    }

    fn clear_dirty(&self) {
        self.dirty.store(false, Ordering::Relaxed);
    }

    fn is_comparator_dirty(&self) -> bool {
        self.comparator_dirty.load(Ordering::Relaxed)
    }

    fn clear_comparator_dirty(&self) {
        self.comparator_dirty.store(false, Ordering::Relaxed);
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl DecoratedPotBlockEntity {
    pub const ID: &'static str = "minecraft:decorated_pot";

    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            decorations: Mutex::new(PotDecorationsImpl::EMPTY),
            items: RwLock::new([ItemStack::EMPTY.clone()]),
            world: OnceLock::new(),
            last_wobble: Mutex::new(None),
            loot_table: Mutex::new(None),
            loot_table_seed: AtomicI64::new(0),
            rolling_loot: AtomicBool::new(false),
            dirty: AtomicBool::new(false),
            comparator_dirty: AtomicBool::new(false),
            retiring: AtomicBool::new(false),
        }
    }

    fn scatter_contents(&self, world: &Arc<World>) {
        let stack = std::mem::replace(
            &mut self.items.write().unwrap_or_else(PoisonError::into_inner)[0],
            ItemStack::EMPTY.clone(),
        );
        if !stack.is_empty() {
            let pos = self.position.0.to_f64();
            world.scatter_stack(pos.x, pos.y, pos.z, stack);
        }
    }

    fn is_live(&self, world: &World) -> bool {
        world
            .get_live_block_entity(&self.position)
            .is_some_and(|live| {
                live.as_any()
                    .downcast_ref::<Self>()
                    .is_some_and(|pot| std::ptr::eq(pot, self))
            })
    }

    pub(crate) fn unpack_loot_table(&self) -> bool {
        let Some(world) = self.world.get().and_then(Weak::upgrade) else {
            return false;
        };
        if !self.has_loot_table() {
            return false;
        }
        // Unload unpublishes the chunk before saving it. Check both identities under the hold.
        let _hold = world.level.hold_unloads();
        if !world.level.is_chunk_loaded(&self.position.chunk_position())
            || !self.is_live(&world)
            || !self.unpack_loot_table_in(&world)
        {
            return false;
        }
        // A listener can detach this inventory by removing the pot or reloading its NBT.
        if !self.is_live(&world) {
            self.scatter_contents(&world);
        }
        true
    }

    fn unpack_loot_table_in(&self, world: &Arc<World>) -> bool {
        // Keep the table visible to saves, but do not roll again on a reentrant slot read.
        let (key, seed) = {
            let table = self
                .loot_table
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let Some(key) = table.as_ref() else {
                return false;
            };
            if self.rolling_loot.swap(true, Ordering::Relaxed) {
                return false;
            }
            (key.clone(), self.loot_table_seed.load(Ordering::Relaxed))
        };
        if !world.cancelled_by_plugin(|| LootGenerateEvent::new(key.clone()))
            && let Some(table) = world.get_loot_table(&key)
        {
            let params = LootContextParameters {
                world: Some(world),
                position: Some(self.position.to_centered_f64()),
                ..Default::default()
            };
            let mut roll =
                generate_loot_with_optional_seed(world, &key, &table, seed, &params, true);
            if let Some(stack) = roll.pop() {
                let mut items = self.items.write().unwrap_or_else(PoisonError::into_inner);
                if items[0].is_empty() {
                    items[0] = stack;
                } else {
                    // A loot listener can fill the only slot while the roll is in progress.
                    drop(items);
                    let pos = self.position.0.to_f64();
                    world.scatter_stack(pos.x, pos.y, pos.z, stack);
                }
            }
        }
        let mut table = self
            .loot_table
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *table = None;
        self.rolling_loot.store(false, Ordering::Relaxed);
        self.mark_dirty();
        true
    }

    pub(crate) fn exclude_active_roll(&self, nbt: &mut NbtCompound) {
        // A listener editing a copy of the saved NBT must not give the replacement a second roll.
        let table = self
            .loot_table
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.rolling_loot.load(Ordering::Relaxed)
            && nbt.get_string("LootTable") == table.as_deref()
            && nbt.get_numeric_long("LootTableSeed").unwrap_or(0)
                == self.loot_table_seed.load(Ordering::Relaxed)
        {
            nbt.child_tags.remove("LootTable");
            nbt.child_tags.remove("LootTableSeed");
        }
    }

    pub fn get_decorations(&self) -> PotDecorationsImpl {
        self.decorations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn get_item(&self) -> Option<ItemStack> {
        let stack = self.get_stack(0);
        (!stack.is_empty()).then_some(stack)
    }

    fn retire(&self) {
        let _items = self.items.write().unwrap_or_else(PoisonError::into_inner);
        self.retiring.store(true, Ordering::Relaxed);
    }

    /// Commits a physical source slot only while this pot still accepts transfers.
    pub(crate) fn try_insert_item_from_slot(
        &self,
        world: &World,
        stack: &mut ItemStack,
        count: u8,
        commit_source: impl FnOnce() -> bool,
    ) -> Option<(u8, u8)> {
        // Keep the mapping stable through the slot commit. A pot can still be mapped
        // while replacement scatters its contents, so also check retirement under its lock.
        let entities = world.block_entities.get(&self.position.chunk_position())?;
        let current = entities
            .get(&self.position)?
            .as_any()
            .downcast_ref::<Self>()?;
        if !std::ptr::eq(current, self) {
            return None;
        }
        self.try_insert_item_with_commit(stack, count, || {
            !self.retiring.load(Ordering::Relaxed) && commit_source()
        })
    }

    /// Commits the source after checking capacity and before inserting under the pot lock.
    pub(crate) fn try_insert_item_with_commit(
        &self,
        stack: &mut ItemStack,
        count: u8,
        commit_source: impl FnOnce() -> bool,
    ) -> Option<(u8, u8)> {
        if stack.is_empty() || count == 0 {
            return None;
        }
        let mut items = self.items.write().unwrap_or_else(PoisonError::into_inner);
        let item = &mut items[0];
        let existing = (!item.is_empty()).then_some(&mut *item);
        let (filled, capacity) = if let Some(existing) = &existing {
            if !existing.are_items_and_components_equal(stack) {
                return None;
            }
            (existing.item_count, existing.get_max_stack_size())
        } else {
            (0, stack.get_max_stack_size())
        };
        let add = count
            .min(stack.item_count)
            .min(capacity.saturating_sub(filled));
        if add == 0 || !commit_source() {
            return None;
        }
        if let Some(existing) = existing {
            existing.item_count += add;
        } else {
            let mut inserted = stack.clone();
            inserted.item_count = add;
            *item = inserted;
        }
        stack.item_count -= add;
        drop(items);
        self.mark_dirty();
        Some((filled + add, capacity))
    }
}

impl Inventory for DecoratedPotBlockEntity {
    fn size(&self) -> usize {
        1
    }

    fn is_empty(&self) -> bool {
        self.get_stack(0).is_empty()
    }

    fn get_stack(&self, slot: usize) -> ItemStack {
        if slot != 0 {
            return ItemStack::EMPTY.clone();
        }
        self.unpack_loot_table();
        self.items.read().unwrap_or_else(PoisonError::into_inner)[0].clone()
    }

    fn remove_stack(&self, slot: usize) -> ItemStack {
        self.remove_stack_specific(slot, self.get_max_count_per_stack())
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
        if slot != 0 {
            return ItemStack::EMPTY.clone();
        }
        self.unpack_loot_table();
        let mut removed = ItemStack::EMPTY.clone();
        if pumpkin_inventory::update_locked_stack(&self.items, slot, &mut |stack| {
            removed = stack.split(amount);
            if stack.is_empty() {
                *stack = ItemStack::EMPTY.clone();
            }
            !removed.is_empty()
        }) {
            self.mark_dirty();
        }
        removed
    }

    fn set_stack(&self, slot: usize, stack: ItemStack) {
        if slot == 0 {
            self.unpack_loot_table();
            self.items.write().unwrap_or_else(PoisonError::into_inner)[0] = stack;
            self.mark_dirty();
        }
    }

    fn update_stack(&self, slot: usize, update: &mut dyn FnMut(&mut ItemStack) -> bool) -> bool {
        if slot != 0 {
            return false;
        }
        self.unpack_loot_table();
        // A hopper may still hold this inventory after a loot handler replaced the pot.
        if let Some(world) = self.world.get().and_then(Weak::upgrade)
            && !self.is_live(&world)
        {
            return false;
        }
        pumpkin_inventory::update_locked_stack(&self.items, slot, update)
    }

    fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Relaxed);
        self.comparator_dirty.store(true, Ordering::Relaxed);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Clearable for DecoratedPotBlockEntity {
    fn clear(&self) {
        self.remove_stack(0);
    }
}

/// Builds the Bedrock block-actor NBT for decorated pots.
#[must_use]
pub fn build_decorated_pot_actor(position: BlockPos, sherds: Option<&[NbtTag]>) -> NbtCompound {
    let default_brick = NbtTag::String("minecraft:brick".into());
    let sherd_tags = if let Some(tags) = sherds
        && tags.len() >= 4
    {
        tags.iter().take(4).cloned().collect()
    } else {
        vec![
            default_brick.clone(),
            default_brick.clone(),
            default_brick.clone(),
            default_brick,
        ]
    };

    super::bedrock::BedrockBlockActorBuilder::new("DecoratedPot", position)
        .put_list("sherds", sherd_tags)
        .finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        entity::{
            Entity,
            ai::test_support,
            projectile::arrow::{ArrowEntity, ArrowPickup},
        },
        plugin::{
            BoxFuture, EventPriority, EventRwHandler,
            api::events::block::block_break::BlockBreakEvent,
        },
        server::Server,
        world::BlockFlags,
    };
    use pumpkin_data::{
        Block, data_component_impl::CanBreakImpl, dimension::Dimension, entity::EntityType,
        item::Item,
    };
    use pumpkin_world::chunk::ChunkData;

    const POS: BlockPos = BlockPos::new(8, 65, 8);

    fn place_pot(server: &Server) -> Arc<World> {
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world
            .level
            .loaded_chunks
            .insert(POS.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(
            &POS,
            Block::DECORATED_POT.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        world
    }

    fn place_loot_pot(server: &Server) -> Arc<World> {
        let world = place_pot(server);
        let mut data = NbtCompound::new();
        data.put_string("LootTable", "minecraft:pots/trial_chambers/corridor".into());
        data.put_long("LootTableSeed", 123);
        assert_eq!(world.load_block_entity_nbt(POS, &data), Some(true));
        world
    }

    fn pot_inventory(world: &World) -> Option<Arc<dyn Inventory>> {
        world.get_block_entity(&POS)?.get_inventory()
    }

    #[derive(Clone, Copy)]
    enum DuringRoll {
        Remove,
        RemoveBoth,
        Reload,
        Insert,
        Replace,
        Unload,
    }

    impl EventRwHandler<LootGenerateEvent> for DuringRoll {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            _: &'a mut LootGenerateEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
                let stack = ItemStack::new(1, &Item::DIAMOND);
                match self {
                    Self::Unload => {
                        // The scheduler unpublishes before the unload hook snapshots the pot.
                        if !world.level.unloads_held() {
                            reload_pot_chunk(&world);
                        }
                    }
                    Self::Remove | Self::RemoveBoth => {
                        if matches!(self, Self::RemoveBoth) {
                            world.set_block_state(
                                &POS.west(),
                                Block::AIR.default_state.id,
                                BlockFlags::NOTIFY_ALL,
                            );
                        }
                        world.set_block_state(
                            &POS,
                            Block::AIR.default_state.id,
                            BlockFlags::NOTIFY_ALL,
                        );
                    }
                    Self::Insert => {
                        let saved = world.get_block_entity_nbt(&POS).unwrap();
                        assert_eq!(
                            saved.get_string("LootTable"),
                            Some("minecraft:pots/trial_chambers/corridor")
                        );
                        assert_eq!(saved.get_long("LootTableSeed"), Some(123));
                        pot_inventory(&world).unwrap().set_stack(0, stack);
                    }
                    Self::Reload | Self::Replace => {
                        if matches!(self, Self::Replace) {
                            world.set_block_state(
                                &POS,
                                Block::DECORATED_POT.default_state.id,
                                BlockFlags::NOTIFY_ALL,
                            );
                        }
                        let mut nbt = world.get_block_entity_nbt(&POS).unwrap();
                        nbt.put_compound("item", stack.to_nbt().unwrap());
                        world.load_block_entity_nbt(POS, &nbt);
                    }
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failed_dropper_transfer_only_restores_to_a_live_source()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::{
            BlockBehaviour, OnScheduledTickArgs, blocks::redstone::dropper::DropperBlock,
        };
        use pumpkin_data::block_properties::{DispenserLikeProperties, Facing};

        for action in [DuringRoll::Remove, DuringRoll::RemoveBoth] {
            let folder = tempfile::tempdir()?;
            let server = test_support::server(&folder).await?;
            let world = place_loot_pot(&server);
            let source = POS.west();
            let mut props = DispenserLikeProperties::default(&Block::DROPPER);
            props.facing = Facing::East;
            let state_id = props.to_state_id(&Block::DROPPER);
            world.set_block_state(&source, state_id, BlockFlags::NOTIFY_ALL);
            let dropper = world
                .get_block_entity(&source)
                .and_then(BlockEntity::get_inventory)
                .ok_or("missing dropper")?;
            dropper.set_stack(0, ItemStack::new(1, &Item::DIAMOND));
            server
                .plugin_manager
                .register_blocking(Arc::new(action), EventPriority::Normal, None);
            DropperBlock.on_scheduled_tick(OnScheduledTickArgs {
                world: &world,
                block: &Block::DROPPER,
                state_id,
                position: &source,
            });
            assert_eq!(world.get_block_state_id(&POS), Block::AIR.default_state.id);
            let removed = matches!(action, DuringRoll::RemoveBoth);
            let diamonds: u32 = world
                .get_nearby_entities(source.to_centered_f64(), 2.0)
                .values()
                .filter_map(|entity| entity.get_item_entity())
                .map(|item| {
                    let stack = item.get_item_stack().lock().unwrap();
                    if stack.item.id == Item::DIAMOND.id {
                        u32::from(stack.item_count)
                    } else {
                        0
                    }
                })
                .sum();
            assert_eq!(diamonds, u32::from(removed));
            assert_eq!(dropper.get_stack(0).item_count, u8::from(!removed));
        }
        Ok(())
    }

    fn reload_pot_chunk(world: &World) {
        use pumpkin_world::level::ChunkSaveHook;
        let (_, chunk) = world
            .level
            .loaded_chunks
            .remove(&POS.chunk_position())
            .unwrap();
        world.before_chunk_save(&chunk, true);
        world
            .level
            .loaded_chunks
            .insert(POS.chunk_position(), chunk);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unloading_a_pot_cannot_replay_its_roll() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = place_loot_pot(&server);
        let stale = pot_inventory(&world).ok_or("missing inventory")?;
        reload_pot_chunk(&world);
        let pot = pot_inventory(&world).ok_or("missing restored inventory")?;
        server.plugin_manager.register_blocking(
            Arc::new(DuringRoll::Unload),
            EventPriority::Normal,
            None,
        );
        let stack = pot.get_stack(0);
        // A cached inventory reference must not roll the saved table a second time.
        assert!(stale.get_stack(0).is_empty());
        assert!(
            world
                .get_nearby_entities(POS.to_centered_f64(), 1.0)
                .is_empty()
        );
        assert_eq!((stack.item.id, stack.item_count), (Item::EMERALD.id, 3));
        assert!(!world.level.unloads_held());
        reload_pot_chunk(&world);
        let restored = world.get_block_entity(&POS).ok_or("missing saved pot")?;
        assert!(!restored.has_loot_table());
        let saved = restored
            .get_inventory()
            .ok_or("missing saved inventory")?
            .get_stack(0);
        assert!(stack.are_equal(&saved));
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn loot_listeners_preserve_the_roll_and_the_live_inventory()
    -> Result<(), Box<dyn std::error::Error>> {
        for action in [
            DuringRoll::Remove,
            DuringRoll::Reload,
            DuringRoll::Insert,
            DuringRoll::Replace,
        ] {
            let folder = tempfile::tempdir()?;
            let server = test_support::server(&folder).await?;
            let world = place_loot_pot(&server);
            let pot = pot_inventory(&world).ok_or("missing pot")?;
            server
                .plugin_manager
                .register_blocking(Arc::new(action), EventPriority::Normal, None);
            if matches!(action, DuringRoll::Replace) {
                world.set_block_state(&POS, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
            } else {
                let _ = pot.get_stack(0);
            }
            if !matches!(action, DuringRoll::Remove) {
                assert!(
                    !world
                        .get_block_entity(&POS)
                        .ok_or("missing pot")?
                        .has_loot_table()
                );
                let current = pot_inventory(&world).ok_or("replacement inventory lost")?;
                assert_eq!(current.get_stack(0).item.id, Item::DIAMOND.id);
            }
            let drops = world.get_nearby_entities(POS.to_centered_f64(), 1.0);
            assert_eq!(drops.len(), 1);
            let item = drops
                .values()
                .next()
                .and_then(|e| e.get_item_entity())
                .ok_or("missing drop")?;
            let stack = item
                .get_item_stack()
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            assert_eq!((stack.item.id, stack.item_count), (Item::EMERALD.id, 3));
        }
        Ok(())
    }

    #[test]
    fn pick_with_pending_loot_cannot_also_copy_the_roll() {
        use pumpkin_data::data_component_impl::ContainerImpl;
        let mut nbt = NbtCompound::new();
        nbt.put_string("LootTable", "minecraft:pots/trial_chambers/corridor".into());
        let mut picked = ItemStack::new(1, &Item::DECORATED_POT);
        picked.set_data_component(BlockEntityDataImpl { nbt });
        let pot = DecoratedPotBlockEntity::new(POS);
        pot.set_stack(0, ItemStack::new(3, &Item::EMERALD));
        pot.collect_pick_item_components(&mut picked);
        assert!(
            picked
                .get_data_component::<ContainerImpl>()
                .is_none_or(|c| c.items.is_empty())
        );
    }

    #[test]
    fn placed_pot_preserves_container_loot_and_seed() {
        let mut stack = ItemStack::new(1, &Item::DECORATED_POT);
        stack.set_data_component(ContainerLootImpl {
            loot_table: "minecraft:pots/trial_chambers/corridor".into(),
            seed: 123,
        });
        let pot = DecoratedPotBlockEntity::new(POS);
        pot.apply_item_components(&stack);
        let mut saved = NbtCompound::new();
        pot.write_nbt(&mut saved);
        assert_eq!(
            saved.get_string("LootTable"),
            Some("minecraft:pots/trial_chambers/corridor")
        );
        assert_eq!(saved.get_long("LootTableSeed"), Some(123));
    }

    struct ReplacePot;

    impl EventRwHandler<BlockBreakEvent> for ReplacePot {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut BlockBreakEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                for block in [&Block::AIR, &Block::DECORATED_POT] {
                    event.world.set_block_state(
                        &POS,
                        block.default_state.id,
                        BlockFlags::NOTIFY_ALL,
                    );
                }
            })
        }
    }

    fn decorate_pot(world: &Arc<World>) {
        let mut sherds = NbtCompound::new();
        sherds.put_string("front", "minecraft:flow_pottery_sherd".into());
        let mut data = NbtCompound::new();
        data.put_compound("sherds", sherds);
        assert_eq!(world.load_block_entity_nbt(POS, &data), Some(true));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wither_drops_intact_pot_with_decorations() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = place_pot(&server);
        decorate_pot(&world);
        let hit = POS.to_centered_f64();
        let wither = crate::entity::boss::wither::WitherEntity::new(Entity::new(
            world.clone(),
            hit,
            &EntityType::WITHER,
        ));
        let state = world.get_block_state_id(&POS);
        assert_eq!(
            world.break_block_if_state(&POS, state, BlockFlags::NOTIFY_ALL, Some(wither.as_ref())),
            Some(state)
        );
        let drops = world.get_nearby_entities(hit, 1.0);
        let item = drops
            .values()
            .find_map(|entity| entity.get_item_entity())
            .ok_or("missing pot drop")?;
        let stack = item.get_item_stack().lock().unwrap();
        assert_eq!(stack.item.id, Item::DECORATED_POT.id);
        assert_eq!(
            stack
                .get_data_component::<PotDecorationsImpl>()
                .and_then(|decorations| decorations.front.as_ref())
                .map(|front| front.item.id),
            Some(Item::FLOW_POTTERY_SHERD.id)
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn projectile_drops_original_sherds_and_spares_replacement()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = place_pot(&server);
        decorate_pot(&world);
        let hit = POS.to_centered_f64();
        let arrow = ArrowEntity::new_with_item(
            Entity::new(world.clone(), hit, &EntityType::ARROW),
            None,
            &ItemStack::new(1, &Item::ARROW),
            ArrowPickup::Disallowed,
        );
        let block = &Block::DECORATED_POT;
        let shoot = || {
            world.block_registry.on_projectile_hit(
                block,
                &world,
                &arrow,
                &POS,
                block.default_state,
                &hit,
                &server,
            );
        };
        shoot();
        assert_eq!(world.get_block_state_id(&POS), Block::AIR.default_state.id);
        assert!(world.get_nearby_entities(hit, 1.0).values().any(|entity| {
            entity.get_item_entity().is_some_and(|item| {
                item.get_item_stack().lock().unwrap().item.id == Item::FLOW_POTTERY_SHERD.id
            })
        }));

        world.set_block_state(&POS, block.default_state.id, BlockFlags::NOTIFY_ALL);
        let original = world.get_block_entity(&POS).ok_or("missing pot")?;
        server
            .plugin_manager
            .register_blocking(Arc::new(ReplacePot), EventPriority::Normal, None);
        let drop_count = || {
            world
                .get_nearby_entities(hit, 1.0)
                .values()
                .filter(|entity| entity.get_item_entity().is_some())
                .count()
        };
        let before = drop_count();
        shoot();
        assert_eq!(drop_count(), before);
        assert_eq!(world.get_block_state_id(&POS), block.default_state.id);
        assert!(!Arc::ptr_eq(
            &original,
            &world.get_block_entity(&POS).ok_or("missing replacement")?
        ));
        Ok(())
    }

    struct EmptyPot;

    impl EventRwHandler<BlockBreakEvent> for EmptyPot {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut BlockBreakEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if let Some(pot) = pot_inventory(&event.world) {
                    pot.remove_stack(0);
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn projectile_loses_nbt_permission_during_break_event()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = place_pot(&server);
        server
            .defaultgamemode
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .gamemode = pumpkin_util::GameMode::Adventure;
        let pot = pot_inventory(&world).ok_or("missing pot")?;
        pot.set_stack(0, ItemStack::new(1, &Item::EMERALD));
        let mut predicate = NbtCompound::new();
        predicate.put_compound(
            "nbt",
            world.get_block_entity_nbt(&POS).ok_or("missing data")?,
        );
        let mut stack = ItemStack::new(1, &Item::ARROW);
        stack.set_data_component(CanBreakImpl {
            predicate: NbtTag::Compound(predicate),
        });
        let hit = POS.to_centered_f64();
        let arrow = ArrowEntity::new_with_item(
            Entity::new(world.clone(), hit, &EntityType::ARROW),
            None,
            &stack,
            ArrowPickup::Disallowed,
        );
        server
            .plugin_manager
            .register_blocking(Arc::new(EmptyPot), EventPriority::Normal, None);
        let block = &Block::DECORATED_POT;
        world.block_registry.on_projectile_hit(
            block,
            &world,
            &arrow,
            &POS,
            block.default_state,
            &hit,
            &server,
        );
        assert!(pot.is_empty());
        assert_eq!(world.get_block_state_id(&POS), block.default_state.id);
        Ok(())
    }

    #[test]
    fn decorated_pot_actor_builder() {
        let pos = BlockPos::new(2, 64, 2);
        let sherds = vec![
            NbtTag::String("minecraft:archer_pottery_sherd".into()),
            NbtTag::String("minecraft:brick".into()),
            NbtTag::String("minecraft:prize_pottery_sherd".into()),
            NbtTag::String("minecraft:miner_pottery_sherd".into()),
        ];
        let nbt = build_decorated_pot_actor(pos, Some(&sherds));
        assert_eq!(nbt.get_string("id"), Some("DecoratedPot"));
        let list = nbt.get_list("sherds").expect("sherds missing");
        assert_eq!(list.len(), 4);
        assert_eq!(
            list[0].extract_string(),
            Some("minecraft:archer_pottery_sherd")
        );
        assert_eq!(list[1].extract_string(), Some("minecraft:brick"));
    }

    #[test]
    fn decorated_pot_26_3_compound_and_legacy_list_nbt_roundtrip() {
        let pos = BlockPos::new(1, 70, 3);
        let mut sherds_compound = NbtCompound::new();
        let mut back_template = NbtCompound::new();
        back_template.put_string("id", "minecraft:flow_pottery_sherd".to_string());
        sherds_compound.put_compound("back", back_template);
        sherds_compound.put_string("front", "minecraft:brick".to_string());

        let mut nbt = NbtCompound::new();
        nbt.put_compound("sherds", sherds_compound);
        nbt.put_string(
            "LootTable",
            "minecraft:pots/trial_chambers/corridor".to_string(),
        );
        nbt.put_long("LootTableSeed", 42);

        let pot = DecoratedPotBlockEntity::from_nbt(&nbt, pos);
        assert!(pot.has_loot_table());
        let decorations = pot.get_decorations();
        assert_eq!(
            decorations.back.as_ref().map(|s| s.item.id),
            Some(Item::FLOW_POTTERY_SHERD.id)
        );
        assert!(decorations.left.is_none());
        assert!(decorations.right.is_none());
        assert_eq!(
            decorations.front.as_ref().map(|s| s.item.id),
            Some(Item::BRICK.id)
        );

        let mut written = NbtCompound::new();
        pot.write_nbt(&mut written);
        assert_eq!(
            written.get_string("LootTable"),
            Some("minecraft:pots/trial_chambers/corridor")
        );
        assert_eq!(written.get_long("LootTableSeed"), Some(42));
        assert_eq!(pot.update_packet_nbt(), Some(written.clone()));
        let written_sherds = written
            .get_compound("sherds")
            .expect("26.3 sherds compound");
        assert!(written_sherds.get_compound("back").is_some());
        assert!(written_sherds.get("left").is_none());
        assert!(written_sherds.get("right").is_none());
        assert!(written_sherds.get_compound("front").is_some());

        // Stored items must not be copied into ContainerImpl on block drop.
        written.child_tags.remove("LootTable");
        let pot = DecoratedPotBlockEntity::from_nbt(&written, pos);
        pot.set_stack(0, ItemStack::new(5, &Item::EMERALD));
        let mut dropped = ItemStack::new(1, &Item::DECORATED_POT);
        pot.collect_item_components(&mut dropped);
        assert_eq!(
            dropped.get_data_component::<PotDecorationsImpl>(),
            Some(&decorations)
        );
        assert!(
            dropped
                .get_data_component::<pumpkin_data::data_component_impl::ContainerImpl>()
                .is_none_or(|c| c.items.is_empty())
        );

        pot.collect_pick_item_components(&mut dropped);
        let picked = DecoratedPotBlockEntity::new(pos);
        picked.apply_item_components(&dropped);
        assert_eq!(picked.get_stack(0).item_count, 5);

        // Legacy 4-string List fallback.
        let mut legacy_nbt = NbtCompound::new();
        legacy_nbt.put_list(
            "sherds",
            vec![
                NbtTag::String("minecraft:archer_pottery_sherd".into()),
                NbtTag::String("minecraft:brick".into()),
                NbtTag::String("minecraft:prize_pottery_sherd".into()),
                NbtTag::String("minecraft:miner_pottery_sherd".into()),
            ],
        );
        let legacy_pot = DecoratedPotBlockEntity::from_nbt(&legacy_nbt, pos);
        let legacy_dec = legacy_pot.get_decorations();
        assert_eq!(
            legacy_dec.back.as_ref().map(|s| s.item.id),
            Some(Item::ARCHER_POTTERY_SHERD.id)
        );
        assert_eq!(
            legacy_dec.left.as_ref().map(|s| s.item.id),
            Some(Item::BRICK.id)
        );
        assert_eq!(
            legacy_dec.right.as_ref().map(|s| s.item.id),
            Some(Item::PRIZE_POTTERY_SHERD.id)
        );
        assert_eq!(
            legacy_dec.front.as_ref().map(|s| s.item.id),
            Some(Item::MINER_POTTERY_SHERD.id)
        );
    }
}
