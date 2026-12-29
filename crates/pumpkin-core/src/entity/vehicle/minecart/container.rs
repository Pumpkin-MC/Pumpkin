use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard};

use pumpkin_data::item_stack::ItemStack;
use pumpkin_inventory::generic_container_screen_handler::{create_generic_9x3, create_hopper};
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_inventory::screen_handler::{
    InventoryPlayer, ScreenHandler, ScreenHandlerFactory, SharedScreenHandler,
};
use pumpkin_inventory::{Clearable, Inventory};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;

use crate::entity::{Entity, EntityBase, player::Player};
use crate::world::World;
use crate::world::loot::{LootContextParameters, get_loot_table, place_items_in_slots};

#[derive(Default)]
struct VehicleLoot {
    table: Option<(String, i64)>,
    generating: bool,
    edits: usize,
    removal: Option<CargoRemoval>,
}

struct CargoRemoval {
    vehicle: uuid::Uuid,
    scatter: Option<(Arc<World>, Vector3<f64>)>,
    claim: crate::world::CargoClaim,
    generated: Option<Vec<ItemStack>>,
}

/// A hopper or menu can still own the source lock after the cargo edit
/// ends. Only the world may run spawn callbacks for these deferred drops.
pub struct PendingVehicleDrops {
    pub(crate) vehicle: uuid::Uuid,
    // The final save drains the queue while the world is still live.
    world: std::sync::Weak<World>,
    _claim: crate::world::CargoClaim,
    pos: Vector3<f64>,
    items: Vec<ItemStack>,
    table: Option<(String, i64)>,
    generated: Option<Vec<ItemStack>>,
}

impl PendingVehicleDrops {
    pub(crate) fn scatter(self) {
        let Some(world) = self.world.upgrade() else {
            return;
        };
        let pos = self.pos;
        let _scatter = world.claim_vehicle_drop(
            pumpkin_util::math::position::BlockPos::floored(pos.x, pos.y, pos.z).chunk_position(),
        );
        let mut items = self.items;
        let table = self.table;
        if let Some((key, seed)) = table {
            let generated = self.generated.or_else(|| {
                Some(world.get_loot_table(&key)?.generate_loot_with_context(
                    seed,
                    &LootContextParameters {
                        world: Some(&world),
                        position: Some(pos),
                        ..Default::default()
                    },
                ))
            });
            if let Some(generated) = generated {
                place_items_in_slots(&mut items, generated, seed);
            }
        }
        for item in items {
            world.scatter_stack(pos.x, pos.y, pos.z, item);
        }
    }
}

// An edit can itself cause removal. Finish only after the slot lock is
// released, and never invoke loot or item spawn callbacks under either lock.
struct CargoEdit<'a>(&'a MinecartInventory);

pub struct HopperTransfer<'a> {
    _edit: CargoEdit<'a>,
    claim: std::sync::OnceLock<crate::world::CargoClaim>,
}

impl HopperTransfer<'_> {
    // The source is selected by bounding box. Include adjoining chunks
    // within the search radius plus the widest chest boat half-width.
    // Wait for a candidate so empty scans never invalidate a snapshot.
    pub(crate) fn claim(&self, world: &World, pos: Vector3<f64>) {
        use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
        self.claim.get_or_init(|| {
            let min = BlockPos::floored(pos.x - 2.0, pos.y, pos.z - 2.0).chunk_position();
            let max = BlockPos::floored(pos.x + 2.0, pos.y, pos.z + 2.0).chunk_position();
            world.claim_hopper_transfer(
                (min.x..=max.x).flat_map(|x| (min.y..=max.y).map(move |z| Vector2::new(x, z))),
            )
        });
    }
}

impl Drop for CargoEdit<'_> {
    fn drop(&mut self) {
        self.0.loot().edits -= 1;
        self.0.finish_removal(true);
    }
}

struct LootGeneration<'a>(&'a MinecartInventory);

impl Drop for LootGeneration<'_> {
    fn drop(&mut self) {
        self.0.loot().generating = false;
        self.0.finish_removal(true);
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
        if !reason.should_destroy() {
            return;
        }
        let world = entity.world.load_full();
        let drops = world.level_info.load().game_rules.entity_drops;
        let mut loot = self.loot();
        if !self.claim_drops() {
            return;
        }
        loot.removal = Some(CargoRemoval {
            vehicle: entity.entity_uuid,
            claim: world.claim_vehicle_drop(entity.chunk_pos.load()),
            scatter: drops.then(|| (world, entity.pos.load())),
            generated: None,
        });
        drop(loot);
        self.finish_removal(false);
    }

    fn finish_removal(&self, defer: bool) {
        if !self.drops_claimed.load(Ordering::Acquire) {
            return;
        }
        let (removal, table) = {
            let mut loot = self.loot();
            if loot.generating || loot.edits != 0 {
                return;
            }
            let Some(removal) = loot.removal.take() else {
                return;
            };
            (removal, loot.table.take())
        };
        let items = std::mem::take(&mut *self.write_items());
        let Some((world, pos)) = removal.scatter else {
            return;
        };
        // A mounted autosave can still own this cargo. Keep it unavailable
        // to pickups until the rider's replacement record is durable.
        let private = world
            .server
            .upgrade()
            .is_some_and(|server| !server.player_data_storage.vehicle_released(removal.vehicle));
        let drops = PendingVehicleDrops {
            vehicle: removal.vehicle,
            world: Arc::downgrade(&world),
            _claim: if private {
                world.claim_pending_drop(pos)
            } else {
                removal.claim
            },
            pos,
            items,
            table,
            generated: removal.generated,
        };
        if private || defer || std::thread::panicking() {
            world.pending_vehicle_drops.push(drops);
        } else {
            drops.scatter();
        }
    }

    fn begin_edit(&self) -> Option<CargoEdit<'_>> {
        let mut loot = self.loot();
        if self.drops_claimed.load(Ordering::Acquire) {
            return None;
        }
        loot.edits += 1;
        Some(CargoEdit(self))
    }

    // Keep destruction pending until the hopper has committed and unlocked
    // the source, including any remainder returned to a source container.
    pub(crate) fn begin_transfer(&self) -> Option<HopperTransfer<'_>> {
        Some(HopperTransfer {
            _edit: self.begin_edit()?,
            claim: std::sync::OnceLock::new(),
        })
    }

    fn edit<T>(&self, update: impl FnOnce(&mut [ItemStack]) -> Option<T>) -> Option<T> {
        let _edit = self.begin_edit()?;
        let mut items = self.write_items();
        if self.drops_claimed.load(Ordering::Acquire) {
            return None;
        }
        update(&mut items)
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
        if self.drops_claimed.load(Ordering::Acquire) {
            return;
        }
        // Vanilla readChestVehicleSaveData replaces both sources of cargo together.
        items.fill_with(|| ItemStack::EMPTY.clone());
        // Vanilla ignores Items beside LootTable. Only restore the overlay
        // written for edits through a menu opened before the table was set.
        if loot_table.is_none() || nbt.get_bool("PumpkinPendingItems") == Some(true) {
            self.read_data(nbt, &mut items);
        }
        pending.table = loot_table;
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        let Ok(loot) = self.loot_table.try_lock() else {
            return;
        };
        if self.drops_claimed.load(Ordering::Acquire) {
            return;
        }
        if let Ok(items) = self.items.try_read() {
            Self::write_cargo(nbt, loot.table.as_ref(), &items);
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
        let cargo = self.lock_matching_cargo(saved)?;
        (Arc::strong_count(self) == 1).then_some(cargo)
    }

    pub(crate) fn lock_matching_cargo(&self, saved: &NbtCompound) -> Option<CargoHandoff<'_>> {
        let loot = self.loot_table.try_lock().ok()?;
        let items = self.items.try_write().ok()?;
        let retired = self.retired.try_write().ok()?;
        if *retired
            || loot.generating
            || loot.edits != 0
            || self.drops_claimed.load(Ordering::Acquire)
        {
            return None;
        }
        let mut live = NbtCompound::new();
        Self::write_cargo(&mut live, loot.table.as_ref(), &items);
        ["Items", "LootTable", "LootTableSeed", "PumpkinPendingItems"]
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
            if items.iter().all(ItemStack::is_empty) {
                return;
            }
            nbt.put_bool("PumpkinPendingItems", true);
        }
        let mut list: Vec<pumpkin_nbt::tag::NbtTag> = Vec::new();
        for (slot, stack) in items.iter().enumerate() {
            if let Some(mut compound) = stack.to_nbt() {
                compound.put_byte("Slot", slot as i8);
                list.push(pumpkin_nbt::tag::NbtTag::Compound(compound));
            }
        }
        nbt.put("Items", pumpkin_nbt::tag::NbtTag::List(list));
    }

    /// Vanilla `AbstractContainerMenu.getRedstoneSignalFromContainer`.
    /// Over-stacked slots can push it past 15, as in vanilla.
    pub fn redstone_signal(&self) -> i32 {
        if self.drops_claimed.load(Ordering::Acquire) {
            return 0;
        }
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
            let table = params
                .world
                .map_or_else(|| get_loot_table(key), |world| world.get_loot_table(key))?;
            Some(table.generate_loot_with_context(seed, params))
        })
    }

    fn materialize_loot(
        self: &Arc<Self>,
        generate: impl FnOnce(&str, i64) -> Option<Vec<ItemStack>>,
    ) -> bool {
        // Keep the table available to saves while evaluating loot without inventory locks.
        let pending = {
            let mut loot = self.loot();
            if loot.generating || self.drops_claimed.load(Ordering::Acquire) {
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
        if loot.table.as_ref() != Some(&pending) {
            return false;
        }
        if let Some(removal) = &mut loot.removal {
            removal.generated = Some(generated);
            return false;
        }
        let Ok(mut items) = self.items.try_write() else {
            return false;
        };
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
        self.drops_claimed.load(Ordering::Acquire)
            || self.read_items().iter().all(ItemStack::is_empty)
    }

    fn get_stack(&self, slot: usize) -> ItemStack {
        if self.drops_claimed.load(Ordering::Acquire) {
            return ItemStack::EMPTY.clone();
        }
        self.read_items()
            .get(slot)
            .cloned()
            .unwrap_or_else(|| ItemStack::EMPTY.clone())
    }

    fn remove_stack(&self, slot: usize) -> ItemStack {
        self.edit(|items| {
            Some(std::mem::replace(
                items.get_mut(slot)?,
                ItemStack::EMPTY.clone(),
            ))
        })
        .unwrap_or_else(|| ItemStack::EMPTY.clone())
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
        self.edit(|items| {
            let stack = items.get_mut(slot)?;
            (!stack.is_empty() && amount > 0).then(|| stack.split(amount))
        })
        .unwrap_or_else(|| ItemStack::EMPTY.clone())
    }

    fn set_stack(&self, slot: usize, stack: ItemStack) {
        self.edit(|items| {
            *items.get_mut(slot)? = stack;
            Some(())
        });
    }

    fn update_stack(&self, slot: usize, update: &mut dyn FnMut(&mut ItemStack) -> bool) -> bool {
        self.edit(|items| items.get_mut(slot).map(update))
            .unwrap_or(false)
    }

    fn update_pair(
        &self,
        first: usize,
        second: usize,
        update: &mut dyn FnMut(&mut ItemStack, &mut ItemStack) -> bool,
    ) -> bool {
        self.edit(|items| {
            let [a, b] = items.get_disjoint_mut([first, second]).ok()?;
            Some(update(a, b))
        })
        .unwrap_or(false)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Clearable for MinecartInventory {
    fn clear(&self) {
        self.edit(|items| {
            items.fill_with(|| ItemStack::EMPTY.clone());
            Some(())
        });
    }
}

// ContainerEntity.isChestVehicleStillValid
fn can_open_vehicle(player: &dyn InventoryPlayer, vehicle: &dyn EntityBase) -> bool {
    let Some(player) = player.as_any().downcast_ref::<Player>() else {
        return false;
    };
    let entity = vehicle.get_entity();
    entity.is_alive()
        && Arc::ptr_eq(&player.world(), &entity.world.load())
        && player.can_interact_with_entity(vehicle, 4.0)
}

struct MinecartScreenFactory {
    vehicle: Arc<dyn EntityBase>,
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
        if self.inventory.has_loot_table() || !can_open_vehicle(player, self.vehicle.as_ref()) {
            return None;
        }
        let inventory: Arc<dyn Inventory> = self.inventory.clone();
        let mut handler = if self.hopper {
            create_hopper(sync_id, player_inventory, inventory, player)
        } else {
            create_generic_9x3(sync_id, player_inventory, inventory, player)
        };
        handler.get_behaviour_mut().vehicle_slots = self.inventory.size();
        let vehicle = Arc::downgrade(&self.vehicle);
        handler.validity_check = Some(Box::new(move |player| {
            vehicle
                .upgrade()
                .is_some_and(|vehicle| can_open_vehicle(player, vehicle.as_ref()))
        }));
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
    let Some(vehicle) = player.world().get_entity_by_id(entity.entity_id) else {
        return false;
    };
    if !std::ptr::eq(vehicle.get_entity(), entity)
        || !can_open_vehicle(player.as_ref(), vehicle.as_ref())
    {
        return false;
    }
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

    let opened = player
        .open_handled_screen(
            &MinecartScreenFactory {
                vehicle,
                inventory,
                title: entity.custom_name.load().as_ref().clone().unwrap_or(title),
                hopper,
            },
            None,
        )
        .is_some();
    if opened && !hopper {
        player
            .open_container_vehicle
            .store(entity.world.load().get_entity_by_id(entity.entity_id));
        entity.world.load().game_event(
            Some(player.as_ref()),
            pumpkin_data::game_event::GameEvent::ContainerOpen,
            entity.pos.load(),
        );
    }
    opened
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
    fn pending_loot_preserves_writes_from_an_existing_menu() {
        let inventory = MinecartInventory::new(2);
        let mut source = NbtCompound::new();
        source.put_string("LootTable", "custom:missing".into());
        inventory.read_nbt(&source);
        inventory.set_stack(0, ItemStack::new(1, &Item::APPLE));
        let mut saved = NbtCompound::new();
        inventory.write_nbt(&mut saved);
        assert!(inventory.lock_matching_cargo(&saved).is_some());
        assert!(inventory.lock_matching_cargo(&source).is_none());
        let restored = std::sync::Arc::new(MinecartInventory::new(2));
        restored.read_nbt(&saved);
        assert!(restored.has_loot_table());
        assert_eq!(restored.get_stack(0).item, &Item::APPLE);
        assert!(restored.materialize_loot(|_, _| Some(vec![ItemStack::new(1, &Item::BOOK)])));
        assert_eq!(restored.get_stack(0).item, &Item::APPLE);
        assert_eq!(restored.get_stack(1).item, &Item::BOOK);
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
            // An active edit cannot supply a complete snapshot.
            assert!(snapshot.get_string("LootTable").is_none());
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
        player.get_entity().set_pos(pos);
        player
            .screen_handler_sync_handler
            .store_player(player.clone());
        let cart = std::sync::Arc::new(AbstractMinecart::new(
            world.clone(),
            pos,
            MinecartType::Chest,
        ));
        assert!(world.spawn_entity(cart.clone()));
        let boat = BoatEntity::new(Entity::new(world.clone(), pos, &EntityType::OAK_CHEST_BOAT));
        let mut source = NbtCompound::new();
        source.put_string("LootTable", "custom:missing".into());
        source.put_long("LootTableSeed", 42);
        cart.read_custom_nbt(&source);
        let inventory = cart.container().ok_or("missing chest")?;
        let open = || {
            super::open(
                cart.get_entity(),
                &player,
                inventory,
                pumpkin_util::text::TextComponent::text("Chest"),
                false,
            )
        };
        assert!(!open());
        for vehicle in [cart.as_ref() as &dyn EntityBase, &boat] {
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
        assert!(open());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn vehicle_datapack_loot_on_access_and_unopened_destruction()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::data::datapack::loot_table_loader::parse_loot_table;
        use crate::entity::vehicle::boat::BoatEntity;
        use crate::entity::vehicle::minecart::{AbstractMinecart, MinecartType};
        use crate::entity::{Entity, EntityBase, item::ItemEntity};
        use crate::world::vehicle_tests::{CENTER, vehicle_world};
        use pumpkin_data::entity::EntityType;
        use std::sync::{Arc, PoisonError};

        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let key = "custom:vehicle";
        let table = parse_loot_table(
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}"#,
        ).ok_or("invalid loot table")?;
        server
            .datapack_manager
            .insert_loot_table(key.into(), Arc::new(table));
        let mut source = NbtCompound::new();
        source.put_string("LootTable", key.into());

        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_CHEST_BOAT,
        )));
        boat.read_custom_nbt(&source);
        assert!(world.spawn_entity(boat.clone()));
        boat.kill(boat.as_ref());
        let drops: Vec<_> = world
            .entities
            .load()
            .iter()
            .filter_map(|entity| entity.cast_any().downcast_ref::<ItemEntity>())
            .map(|item| {
                item.get_item_stack()
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get_item()
            })
            .collect();

        let cart = Arc::new(AbstractMinecart::new(
            world.clone(),
            CENTER,
            MinecartType::Chest,
        ));
        cart.read_custom_nbt(&source);
        assert!(world.spawn_entity(cart.clone()));
        let cargo = cart
            .get_container_inventory()
            .ok_or("datapack loot unavailable")?;
        assert!((0..cargo.size()).any(|slot| cargo.get_stack(slot).item == &Item::DIAMOND));
        assert_eq!(drops, [&Item::DIAMOND]);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn destroyed_vehicle_cargo_rejects_stale_handles()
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
        for enabled in [false, true] {
            world.level_info.rcu(|current| {
                let mut info = (**current).clone();
                info.game_rules.entity_drops = enabled;
                info
            });
            let inventory = std::sync::Arc::new(MinecartInventory::new(5));
            let handle = inventory.share().ok_or("missing inventory")?;
            handle.set_stack(0, ItemStack::new(1, &Item::APPLE));
            inventory.drop_on_removal(&entity, RemovalReason::Killed);
            assert!(handle.remove_stack_specific(0, 1).is_empty());
            handle.set_stack(0, ItemStack::new(1, &Item::STONE));
            assert!(handle.remove_stack(0).is_empty());
            assert!(!handle.update_stack(0, &mut |_| true));
            assert!(!handle.update_pair(0, 1, &mut |_, _| true));
            let rest = crate::block::entities::hopper::HopperBlockEntity::add_item(
                None,
                handle.as_ref(),
                ItemStack::new(1, &Item::STONE),
                None,
            );
            assert_eq!(rest.item_count, 1);
            assert!(inventory.share().is_none());
        }
        // Removal inside a slot edit cannot lock that same slot again. The
        // admitted edit finishes before its result is scattered, exactly once.
        let inventory = std::sync::Arc::new(MinecartInventory::new(5));
        assert!(inventory.update_stack(0, &mut |stack| {
            inventory.drop_on_removal(&entity, RemovalReason::Killed);
            *stack = ItemStack::new(1, &Item::DIAMOND);
            true
        }));
        assert!(inventory.is_empty());
        let area = entity.bounding_box.load().expand(2.0, 2.0, 2.0);
        // Only the ordinary removal above has dispatched its spawn callback.
        assert_eq!(
            world
                .get_entities_of_type_at_box(&area, |kind| kind == &EntityType::ITEM)
                .len(),
            1
        );
        world.flush_vehicle_drops();
        assert_eq!(
            world
                .get_entities_of_type_at_box(&area, |kind| kind == &EntityType::ITEM)
                .len(),
            2
        );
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
        assert!(inventory.update_pair(0, 1, &mut |first, second| {
            assert!(!inventory.materialize_loot(|_, _| {
                inventory.drop_on_removal(&entity, RemovalReason::Killed);
                Some(vec![ItemStack::new(1, &Item::COBBLESTONE)])
            }));
            *first = ItemStack::new(1, &Item::APPLE);
            *second = ItemStack::new(1, &Item::DIAMOND);
            true
        }));
        inventory.drop_on_removal(&entity, RemovalReason::Killed);
        assert!(inventory.is_empty());
        assert!(inventory.share().is_none());
        let area = entity.bounding_box.load().expand(2.0, 2.0, 2.0);
        assert!(
            world
                .get_entities_of_type_at_box(&area, |kind| kind == &EntityType::ITEM)
                .is_empty()
        );
        world.flush_vehicle_drops();
        world.flush_vehicle_drops();
        assert_eq!(
            world
                .get_entities_of_type_at_box(&area, |kind| kind == &EntityType::ITEM)
                .len(),
            3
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
