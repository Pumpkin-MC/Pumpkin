use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard};

use pumpkin_data::item_stack::ItemStack;
use pumpkin_inventory::generic_container_screen_handler::{create_generic_9x3, create_hopper};
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_inventory::screen_handler::{
    InventoryPlayer, ScreenHandlerFactory, SharedScreenHandler,
};
use pumpkin_inventory::{Clearable, Inventory};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;

use crate::entity::{Entity, player::Player};
use crate::world::World;
use crate::world::loot::{LootContextParameters, get_loot_table, place_items_in_slots};

#[derive(Default)]
struct VehicleLoot {
    table: Option<(String, i64)>,
    generating: bool,
    scatter_after_generation: Option<(Arc<World>, BlockPos)>,
}

struct LootGeneration<'a>(&'a Arc<MinecartInventory>);

impl Drop for LootGeneration<'_> {
    fn drop(&mut self) {
        let scatter = {
            let mut loot = self.0.loot();
            loot.generating = false;
            loot.scatter_after_generation.take()
        };
        if let Some((world, pos)) = scatter
            && !std::thread::panicking()
        {
            let inventory: Arc<dyn Inventory> = self.0.clone();
            world.scatter_inventory(&pos, &inventory);
        }
    }
}

/// Keep both sources of cargo stable until the registered graph has
/// been retired. An old screen must never be able to withdraw saved items.
pub struct CargoHandoff<'a> {
    retired: RwLockWriteGuard<'a, bool>,
    loot: std::sync::MutexGuard<'a, VehicleLoot>,
    items: RwLockWriteGuard<'a, Vec<ItemStack>>,
}

impl CargoHandoff<'_> {
    pub(crate) fn retire(mut self) {
        self.loot.table.take();
        self.items.clear();
        *self.retired = true;
    }
}

pub struct MinecartInventory {
    // Independent of the slot lock so an ordinary slot write cannot make
    // this container disappear from a hopper lookup or screen open.
    retired: RwLock<bool>,
    items: RwLock<Vec<ItemStack>>,
    size: usize,
    loot_table: Mutex<VehicleLoot>,
    drops_claimed: AtomicBool,
}

impl MinecartInventory {
    pub fn new(size: usize) -> Self {
        Self {
            retired: RwLock::new(false),
            items: RwLock::new(vec![ItemStack::EMPTY.clone(); size]),
            size,
            loot_table: Mutex::default(),
            drops_claimed: AtomicBool::new(false),
        }
    }

    fn read_items(&self) -> RwLockReadGuard<'_, Vec<ItemStack>> {
        self.items
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write_items(&self) -> RwLockWriteGuard<'_, Vec<ItemStack>> {
        self.items
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn loot(&self) -> std::sync::MutexGuard<'_, VehicleLoot> {
        self.loot_table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn claim_drops(&self) -> bool {
        !self.drops_claimed.swap(true, Ordering::AcqRel)
    }

    pub fn drop_on_removal(
        self: &Arc<Self>,
        entity: &crate::entity::Entity,
        reason: crate::entity::RemovalReason,
    ) {
        let world = entity.world.load();
        if !reason.should_destroy()
            || !world.level_info.load().game_rules.entity_drops
            || !self.claim_drops()
        {
            return;
        }
        // Destructive removal already owns the entity, excluding retirement.
        self.unpack_loot(&crate::world::loot::LootContextParameters {
            world: Some(&world),
            position: Some(entity.pos.load()),
            ..Default::default()
        });
        // An in-flight generator owns the eventual drops. Never wait on it
        // inside a removal callback or scatter the still-empty slots.
        {
            let mut loot = self.loot();
            if loot.generating {
                loot.scatter_after_generation = Some((Arc::clone(&world), entity.block_pos.load()));
                return;
            }
        }
        let inventory: Arc<dyn Inventory> = self.clone();
        world.scatter_inventory(&entity.block_pos.load(), &inventory);
    }

    pub fn read_nbt(&self, nbt: &NbtCompound) {
        let loot_table = nbt.get_string("LootTable").map(|loot_table| {
            (
                loot_table.to_owned(),
                nbt.get_long("LootTableSeed").unwrap_or(0),
            )
        });
        let Ok(mut pending) = self.loot_table.try_lock() else {
            return;
        };
        let Ok(mut items) = self.items.try_write() else {
            return;
        };
        // Vanilla readChestVehicleSaveData replaces both sources of cargo together.
        items.fill_with(|| ItemStack::EMPTY.clone());
        if loot_table.is_none() {
            self.read_data(nbt, &mut items);
        }
        pending.table = loot_table;
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        let Ok(loot) = self.loot_table.try_lock() else {
            return;
        };
        if let Some(table) = &loot.table {
            Self::write_cargo(nbt, Some(table), &[]);
        } else if let Ok(items) = self.items.try_read() {
            Self::write_cargo(nbt, None, &items);
        }
    }

    /// Acquire before unpacking loot or touching either side of a transfer.
    /// Keep the handle until the entire operation finishes. Only an existing
    /// handle may be cloned directly. A borrowed owner reference must use
    /// this gate so retirement cannot race the first clone.
    pub(crate) fn share(self: &Arc<Self>) -> Option<Arc<Self>> {
        let retired = self.retired.try_read().ok()?;
        (!*retired && !self.drops_claimed.load(Ordering::Acquire) && !self.loot().generating)
            .then(|| self.clone())
    }

    pub(crate) fn shared_container(self: &Arc<Self>, entity: &Entity) -> Option<Arc<Self>> {
        let inventory = self.share()?;
        if inventory.has_loot_table() {
            let world = entity.world.load();
            if !inventory.unpack_loot(&LootContextParameters {
                world: Some(&world),
                position: Some(entity.pos.load()),
                ..Default::default()
            }) {
                return None;
            }
        }
        Some(inventory)
    }

    pub(crate) fn lock_saved_cargo(
        self: &Arc<Self>,
        saved: &NbtCompound,
    ) -> Option<CargoHandoff<'_>> {
        let loot = self.loot_table.try_lock().ok()?;
        let items = self.items.try_write().ok()?;
        let retired = self.retired.try_write().ok()?;
        if *retired || Arc::strong_count(self) != 1 || loot.generating {
            return None;
        }
        let mut live = NbtCompound::new();
        Self::write_cargo(&mut live, loot.table.as_ref(), &items);
        ["Items", "LootTable", "LootTableSeed"]
            .iter()
            .all(|key| live.get(key) == saved.get(key))
            .then_some(CargoHandoff {
                retired,
                loot,
                items,
            })
    }

    fn write_cargo(nbt: &mut NbtCompound, loot: Option<&(String, i64)>, items: &[ItemStack]) {
        if let Some((loot_table, seed)) = loot {
            nbt.put_string("LootTable", loot_table.clone());
            if *seed != 0 {
                nbt.put_long("LootTableSeed", *seed);
            }
        } else {
            let mut list: Vec<pumpkin_nbt::tag::NbtTag> = Vec::new();
            for (slot, stack) in items.iter().enumerate() {
                if let Some(mut compound) = stack.to_nbt() {
                    compound.put_byte("Slot", slot as i8);
                    list.push(pumpkin_nbt::tag::NbtTag::Compound(compound));
                }
            }
            nbt.put("Items", pumpkin_nbt::tag::NbtTag::List(list));
        }
    }

    /// Vanilla `AbstractContainerMenu.getRedstoneSignalFromContainer`.
    /// Over-stacked slots can push it past 15, as in vanilla.
    pub fn redstone_signal(&self) -> i32 {
        let items = self.read_items();
        let fill: f32 = items
            .iter()
            .filter(|stack| !stack.is_empty())
            .map(|stack| f32::from(stack.item_count) / f32::from(stack.get_max_stack_size()))
            .sum();
        if fill <= 0.0 {
            return 0;
        }
        (fill / self.size as f32 * 14.0).floor() as i32 + 1
    }

    pub fn has_loot_table(&self) -> bool {
        self.loot().table.is_some()
    }

    pub fn unpack_loot(self: &Arc<Self>, params: &LootContextParameters<'_>) -> bool {
        self.materialize_loot(|key, seed| {
            Some(get_loot_table(key)?.generate_loot_with_context(seed, params))
        })
    }

    fn materialize_loot(
        self: &Arc<Self>,
        generate: impl FnOnce(&str, i64) -> Option<Vec<ItemStack>>,
    ) -> bool {
        // Keep the table available to saves while evaluating loot without inventory locks.
        let pending = {
            let mut loot = self.loot();
            if loot.generating {
                return false;
            }
            let Some(pending) = loot.table.clone() else {
                return true;
            };
            loot.generating = true;
            pending
        };
        let _generation = LootGeneration(self);
        let Some(generated) = generate(&pending.0, pending.1) else {
            return false;
        };

        // A pre-existing handle may have written a slot, or a load replaced the table.
        // Select empty slots and fill them under the same lock.
        let mut loot = self.loot();
        let Ok(mut items) = self.items.try_write() else {
            return false;
        };
        if loot.table.as_ref() != Some(&pending) {
            return false;
        }
        place_items_in_slots(&mut items, generated, pending.1);
        loot.table = None;
        !self.drops_claimed.load(Ordering::Acquire)
    }
}

impl Inventory for MinecartInventory {
    fn size(&self) -> usize {
        self.size
    }

    fn is_empty(&self) -> bool {
        self.read_items().iter().all(ItemStack::is_empty)
    }

    fn get_stack(&self, slot: usize) -> ItemStack {
        self.read_items()
            .get(slot)
            .cloned()
            .unwrap_or_else(|| ItemStack::EMPTY.clone())
    }

    fn remove_stack(&self, slot: usize) -> ItemStack {
        self.write_items().get_mut(slot).map_or_else(
            || ItemStack::EMPTY.clone(),
            |stack| std::mem::replace(stack, ItemStack::EMPTY.clone()),
        )
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
        match self.write_items().get_mut(slot) {
            Some(stack) if !stack.is_empty() && amount > 0 => stack.split(amount),
            _ => ItemStack::EMPTY.clone(),
        }
    }

    fn set_stack(&self, slot: usize, stack: ItemStack) {
        if let Some(slot_stack) = self.write_items().get_mut(slot) {
            *slot_stack = stack;
        }
    }

    fn update_stack(&self, slot: usize, update: &mut dyn FnMut(&mut ItemStack) -> bool) -> bool {
        pumpkin_inventory::update_locked_stack(&self.items, slot, update)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Clearable for MinecartInventory {
    fn clear(&self) {
        self.write_items().fill_with(|| ItemStack::EMPTY.clone());
    }
}

struct MinecartScreenFactory {
    inventory: Arc<MinecartInventory>,
    title: TextComponent,
    hopper: bool,
}

impl ScreenHandlerFactory for MinecartScreenFactory {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        player: &dyn InventoryPlayer,
    ) -> Option<SharedScreenHandler> {
        if self.inventory.has_loot_table() {
            return None;
        }
        let inventory: Arc<dyn Inventory> = self.inventory.clone();
        let handler = if self.hopper {
            create_hopper(sync_id, player_inventory, inventory, player)
        } else {
            create_generic_9x3(sync_id, player_inventory, inventory, player)
        };
        Some(Arc::new(Mutex::new(handler)) as SharedScreenHandler)
    }

    fn get_display_name(&self) -> TextComponent {
        self.title.clone()
    }
}

pub fn open(
    entity: &Entity,
    player: &Arc<Player>,
    inventory: &Arc<MinecartInventory>,
    title: TextComponent,
    hopper: bool,
) -> bool {
    let Some(inventory) = inventory.share() else {
        return false;
    };
    if inventory.has_loot_table() {
        if player.is_spectator() {
            return false;
        }
        let world = entity.world.load();
        if !inventory.unpack_loot(&LootContextParameters {
            world: Some(&world),
            position: Some(entity.pos.load()),
            this_entity: Some(player.as_ref()),
            luck: player
                .living_entity
                .get_attribute_value(&pumpkin_data::attributes::Attributes::LUCK)
                as f32,
            ..Default::default()
        }) {
            return false;
        }
    }

    player
        .open_handled_screen(
            &MinecartScreenFactory {
                inventory,
                title: entity.custom_name.load().as_ref().clone().unwrap_or(title),
                hopper,
            },
            None,
        )
        .is_some()
}

/// Vanilla `AbstractMinecartContainer.applyNaturalSlowdown`: fuller carts roll further.
pub(super) fn slowdown(
    entity: &Entity,
    inventory: &MinecartInventory,
    velocity: Vector3<f64>,
) -> Vector3<f64> {
    let mut keep = 0.98f32;
    if !inventory.has_loot_table() {
        keep += (15 - inventory.redstone_signal()) as f32 * 0.001;
    }
    if entity.is_in_water() {
        keep *= 0.95;
    }
    let keep = f64::from(keep);
    velocity.multiply(keep, 0.0, keep)
}

#[cfg(test)]
mod tests {
    use super::MinecartInventory;
    use pumpkin_data::item::Item;
    use pumpkin_data::item_stack::ItemStack;
    use pumpkin_inventory::Inventory;
    use pumpkin_nbt::compound::NbtCompound;

    #[test]
    fn minecart_cargo_handles_exclude_retirement_but_allow_slot_writes() -> Result<(), &'static str>
    {
        let inventory = std::sync::Arc::new(MinecartInventory::new(5));
        let mut saved = NbtCompound::new();
        inventory.write_nbt(&mut saved);
        let mut handle = None;
        inventory.update_stack(0, &mut |_| {
            handle = inventory.share();
            false
        });
        assert!(handle.is_some());
        assert!(inventory.lock_saved_cargo(&saved).is_none());
        drop(handle);

        let pending = inventory
            .lock_saved_cargo(&saved)
            .ok_or("exclusive cargo")?;
        assert!(inventory.share().is_none());
        drop(pending);
        assert!(inventory.share().is_some());
        inventory
            .lock_saved_cargo(&saved)
            .ok_or("exclusive cargo")?
            .retire();
        assert!(inventory.share().is_none());
        assert!(inventory.lock_saved_cargo(&saved).is_none());
        Ok(())
    }

    #[test]
    fn deferred_mineshaft_loot_is_preserved_until_unpacked() {
        let inventory = std::sync::Arc::new(MinecartInventory::new(27));
        let mut source = NbtCompound::new();
        source.put_string(
            "LootTable",
            "minecraft:chests/abandoned_mineshaft".to_string(),
        );
        source.put_long("LootTableSeed", 1234);
        inventory.read_nbt(&source);

        let mut deferred = NbtCompound::new();
        inventory.write_nbt(&mut deferred);
        assert_eq!(
            deferred.get_string("LootTable"),
            Some("minecraft:chests/abandoned_mineshaft")
        );
        assert_eq!(deferred.get_long("LootTableSeed"), Some(1234));
        assert!(deferred.get_list("Items").is_none());

        inventory.unpack_loot(&crate::world::loot::LootContextParameters::default());
        assert!(!inventory.is_empty());

        let mut unpacked = NbtCompound::new();
        inventory.write_nbt(&mut unpacked);
        assert!(unpacked.get_string("LootTable").is_none());
        assert!(unpacked.get_list("Items").is_some());
    }

    #[test]
    fn vehicle_loot_generation_preserves_the_snapshot_and_existing_slots() {
        let inventory = std::sync::Arc::new(MinecartInventory::new(2));
        let mut saved = NbtCompound::new();
        saved.put_string("LootTable", "minecraft:blocks/cobblestone".into());
        saved.put_long("LootTableSeed", 42);
        inventory.read_nbt(&saved);
        assert!(inventory.update_stack(0, &mut |_| {
            assert!(!inventory.unpack_loot(&super::LootContextParameters::default()));
            let mut snapshot = NbtCompound::new();
            inventory.write_nbt(&mut snapshot);
            assert_eq!(snapshot.get_long("LootTableSeed"), Some(42));
            true
        }));
        assert!(inventory.materialize_loot(|key, seed| {
            assert!(inventory.share().is_none());
            assert!(inventory.lock_saved_cargo(&saved).is_none());
            assert!(!inventory.unpack_loot(&super::LootContextParameters::default()));
            let mut snapshot = NbtCompound::new();
            inventory.write_nbt(&mut snapshot);
            assert_eq!(snapshot.get_string("LootTable"), Some(key));
            assert_eq!(snapshot.get_long("LootTableSeed"), Some(seed));
            assert!(snapshot.get_list("Items").is_none());

            inventory.set_stack(0, ItemStack::new(1, &Item::APPLE));
            Some(vec![ItemStack::new(1, &Item::COBBLESTONE)])
        }));
        assert!(!inventory.has_loot_table());
        assert!(inventory.share().is_some());
        assert_eq!(inventory.get_stack(0).item, &Item::APPLE);
        assert_eq!(inventory.get_stack(1).item, &Item::COBBLESTONE);
        let mut snapshot = NbtCompound::new();
        inventory.write_nbt(&mut snapshot);
        assert!(snapshot.get_string("LootTable").is_none());
        assert!(
            snapshot
                .get_list("Items")
                .is_some_and(|items| items.len() == 2)
        );
    }

    #[tokio::test]
    async fn vehicle_unknown_loot_never_exposes_writable_cargo()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::vehicle::boat::BoatEntity;
        use crate::entity::vehicle::minecart::{AbstractMinecart, MinecartType};
        use crate::entity::{Entity, EntityBase};
        use pumpkin_data::entity::EntityType;
        use pumpkin_util::math::vector3::Vector3;

        let folder = tempfile::tempdir()?;
        let (server, world) = crate::world::vehicle_tests::vehicle_world(&folder).await?;
        let (player, _peer) =
            crate::world::vehicle_tests::java_rider(&server, &world, "ChestLoot")?;
        let pos = Vector3::new(8.5, 64.0, 8.5);
        let cart = AbstractMinecart::new(world.clone(), pos, MinecartType::Chest);
        let boat = BoatEntity::new(Entity::new(world.clone(), pos, &EntityType::OAK_CHEST_BOAT));
        let mut source = NbtCompound::new();
        source.put_string("LootTable", "custom:missing".into());
        source.put_long("LootTableSeed", 42);
        cart.read_custom_nbt(&source);
        assert!(!super::open(
            cart.get_entity(),
            &player,
            cart.container().ok_or("missing chest")?,
            pumpkin_util::text::TextComponent::text("Chest"),
            false
        ));
        for vehicle in [&cart as &dyn EntityBase, &boat] {
            vehicle.read_custom_nbt(&source);
            assert!(vehicle.has_container_inventory());
            assert!(vehicle.get_container_inventory().is_none());
            let mut saved = NbtCompound::new();
            vehicle.write_custom_nbt(&mut saved);
            assert_eq!(saved.get_string("LootTable"), Some("custom:missing"));
            assert_eq!(saved.get_long("LootTableSeed"), Some(42));
            assert!(saved.get_list("Items").is_none());

            vehicle.read_custom_nbt(&NbtCompound::new());
            assert!(vehicle.get_container_inventory().is_some());
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn vehicle_loot_removal_during_generation_scatters_once()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{Entity, RemovalReason};
        use pumpkin_data::entity::EntityType;
        use pumpkin_util::math::vector3::Vector3;

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let entity = Entity::new(
            world.clone(),
            Vector3::new(8.5, 64.0, 8.5),
            &EntityType::CHEST_MINECART,
        );
        let inventory = std::sync::Arc::new(MinecartInventory::new(5));
        let mut saved = NbtCompound::new();
        saved.put_string("LootTable", "minecraft:blocks/cobblestone".into());
        inventory.read_nbt(&saved);
        assert!(!inventory.materialize_loot(|_, _| {
            inventory.drop_on_removal(&entity, RemovalReason::Killed);
            Some(vec![ItemStack::new(1, &Item::COBBLESTONE)])
        }));
        inventory.drop_on_removal(&entity, RemovalReason::Killed);
        assert!(inventory.is_empty());
        assert!(inventory.share().is_none());
        let area = entity.bounding_box.load().expand(2.0, 2.0, 2.0);
        assert_eq!(
            world
                .get_entities_of_type_at_box(&area, |kind| kind == &EntityType::ITEM)
                .len(),
            1
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[test]
    fn vehicle_loot_load_cannot_hide_a_busy_slot() {
        let inventory = MinecartInventory::new(5);
        let mut saved = NbtCompound::new();
        saved.put_string("LootTable", "minecraft:blocks/cobblestone".into());
        assert!(inventory.update_stack(0, &mut |stack| {
            inventory.read_nbt(&saved);
            *stack = ItemStack::new(1, &Item::APPLE);
            true
        }));
        assert!(!inventory.has_loot_table());
        assert_eq!(inventory.get_stack(0).item, &Item::APPLE);
    }

    #[test]
    fn slot_outside_the_inventory_is_ignored() {
        let inventory = MinecartInventory::new(5);
        inventory.set_stack(5, ItemStack::new(1, &Item::STONE));

        assert!(inventory.get_stack(5).is_empty());
        assert!(inventory.remove_stack(5).is_empty());
        assert!(inventory.remove_stack_specific(5, 1).is_empty());
        assert!(!inventory.update_stack(5, &mut |_| true));
        assert!(inventory.is_empty());
    }

    #[test]
    fn hopper_insert_tops_up_then_fills_the_next_slot() {
        let inventory = MinecartInventory::new(5);
        inventory.set_stack(0, ItemStack::new(60, &Item::STONE));

        let rest = crate::block::entities::hopper::HopperBlockEntity::add_item(
            None,
            &inventory,
            ItemStack::new(10, &Item::STONE),
            None,
        );

        assert!(rest.is_empty());
        assert_eq!(inventory.get_stack(0).item_count, 64);
        assert_eq!(inventory.get_stack(1).item_count, 6);
    }

    #[test]
    fn chest_minecart_items_round_trip_through_nbt() {
        let inventory = MinecartInventory::new(27);
        inventory.set_stack(8, ItemStack::new(3, &Item::POWERED_RAIL));

        let mut nbt = NbtCompound::new();
        inventory.write_nbt(&mut nbt);

        let restored = MinecartInventory::new(27);
        restored.read_nbt(&nbt);
        let stack = restored.get_stack(8);
        assert_eq!(stack.get_item().id, Item::POWERED_RAIL.id);
        assert_eq!(stack.item_count, 3);
    }
}
