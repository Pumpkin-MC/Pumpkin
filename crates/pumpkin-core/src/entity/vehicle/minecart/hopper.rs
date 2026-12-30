use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::block::entities::hopper::HopperBlockEntity;
use crate::entity::{Entity, player::Player};
use pumpkin_data::{item_stack::ItemStack, translation};
use pumpkin_inventory::{Clearable, Inventory};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;

use super::container::{self, MinecartInventory};

/// A jukebox or chiseled bookshelf can read the receiving slots during
/// `can_transfer_to`. A furnace can reject fuel without reading any slot.
struct HopperDestination<'a> {
    inventory: &'a MinecartInventory,
    ready: &'a (dyn Fn() -> bool + Sync),
}

impl Inventory for HopperDestination<'_> {
    fn size(&self) -> usize {
        self.inventory.size()
    }

    fn is_empty(&self) -> bool {
        self.inventory.is_empty()
    }

    fn get_stack(&self, slot: usize) -> ItemStack {
        if (self.ready)() {
            self.inventory.get_stack(slot)
        } else {
            ItemStack::EMPTY.clone()
        }
    }

    fn remove_stack(&self, slot: usize) -> ItemStack {
        if (self.ready)() {
            self.inventory.remove_stack(slot)
        } else {
            ItemStack::EMPTY.clone()
        }
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
        if (self.ready)() {
            self.inventory.remove_stack_specific(slot, amount)
        } else {
            ItemStack::EMPTY.clone()
        }
    }

    fn set_stack(&self, slot: usize, stack: ItemStack) {
        if (self.ready)() {
            self.inventory.set_stack(slot, stack);
        }
    }

    fn update_stack(&self, slot: usize, update: &mut dyn FnMut(&mut ItemStack) -> bool) -> bool {
        (self.ready)() && self.inventory.update_stack(slot, update)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self.inventory
    }
}

impl Clearable for HopperDestination<'_> {
    fn clear(&self) {
        if (self.ready)() {
            self.inventory.clear();
        }
    }
}

#[derive(Clone)]
pub(super) struct HopperMinecart {
    enabled: Arc<AtomicBool>,
    consumed: Arc<AtomicBool>,
    inventory: Arc<MinecartInventory>,
}

impl HopperMinecart {
    pub(super) fn new() -> Self {
        Self {
            enabled: Arc::new(AtomicBool::new(true)),
            consumed: Arc::default(),
            inventory: Arc::new(MinecartInventory::new(5)),
        }
    }

    pub(super) const fn inventory(&self) -> &Arc<MinecartInventory> {
        &self.inventory
    }

    pub(super) fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    pub(super) fn begin_tick(&self) {
        self.consumed.store(false, Ordering::Relaxed);
    }

    /// The experimental movement loop can cross several inventories. Stop
    /// after the first successful transfer, including the final tick attempt.
    pub(super) fn try_consume_items(&self, entity: &Entity) {
        if !self.consumed.load(Ordering::Relaxed)
            && self.enabled.load(Ordering::Relaxed)
            && entity.is_alive()
            && self.suck_in_items(entity)
        {
            self.consumed.store(true, Ordering::Relaxed);
        }
    }

    fn suck_in_items(&self, entity: &Entity) -> bool {
        let world = entity.world.load();
        let pos = entity.pos.load();
        let source_pos = BlockPos::floored(pos.x, pos.y + 1.5, pos.z);
        let Some(inventory) = self.inventory.share() else {
            return false;
        };
        let Some(transfer) = inventory.begin_transfer() else {
            return false;
        };
        let epoch = entity.vehicle_motion_epoch();
        let current = || {
            entity.is_alive()
                && entity.vehicle_motion_epoch() == epoch
                && entity.pos.load() == pos
                && Arc::ptr_eq(&world, &entity.world.load())
                && self.enabled.load(Ordering::Relaxed)
        };
        // ContainerEntity.getChestVehicleItem unpacks on first slot access.
        // Leave the table pending on an empty scan and never store a pickup
        // behind an unresolved LootTable that would hide the item on save.
        let ready = || {
            if !current() {
                return false;
            }
            transfer.claim(&world, pos);
            if inventory.has_loot_table() {
                return inventory.unpack_loot(&crate::world::loot::LootContextParameters {
                    world: Some(&world),
                    position: Some(pos),
                    ..Default::default()
                }) && current();
            }
            true
        };
        let cart_box = entity.bounding_box.load().expand(0.25, 0.0, 0.25);

        if let Some(source) = HopperBlockEntity::get_container_at_coords(
            &world,
            &source_pos,
            pos.x,
            pos.y + 1.5,
            pos.z,
        ) {
            let destination = HopperDestination {
                inventory: &inventory,
                ready: &ready,
            };
            match HopperBlockEntity::take_from_live_source(
                &destination,
                source.as_ref(),
                ready,
                HopperBlockEntity::source_liveness(&world, source_pos, source.as_ref()),
            ) {
                Ok(true) => return true,
                Ok(false) => {}
                Err(leftover) => {
                    // A concurrent insert filled the slot, drop the item, never void it.
                    let drop_pos = source_pos.to_centered_f64();
                    world.scatter_stack(drop_pos.x, drop_pos.y, drop_pos.z, leftover);
                }
            }
        } else {
            // `Hopper.SUCK_AABB` around the cart; never blocked, the cart isn't grid aligned.
            let suction_box = BoundingBox::new(
                Vector3::new(pos.x - 0.5, pos.y + 0.6875, pos.z - 0.5),
                Vector3::new(pos.x + 0.5, pos.y + 2.0, pos.z + 0.5),
            );
            if Self::pick_up_item_internal(&world, &inventory, &suction_box, ready) {
                return true;
            }
        }
        // Vanilla `MinecartHopper.suckInItems` falls back to its own box either way.
        Self::pick_up_item_internal(&world, &inventory, &cart_box, ready)
    }

    fn pick_up_item_internal(
        world: &Arc<crate::world::World>,
        inventory: &Arc<MinecartInventory>,
        search_box: &BoundingBox,
        ready: impl Fn() -> bool,
    ) -> bool {
        for entity in world.get_entities_at_box(search_box) {
            if !entity.get_entity().is_alive() {
                continue;
            }
            let Some(item) = entity.get_item_entity() else {
                continue;
            };
            if !ready() {
                return false;
            }
            if HopperBlockEntity::pickup_item_entity(inventory.as_ref(), item) {
                return true;
            }
        }
        false
    }

    pub(super) fn interact(&self, entity: &crate::entity::Entity, player: &Arc<Player>) -> bool {
        container::open(
            entity,
            player,
            &self.inventory,
            TextComponent::translate_cross(
                translation::java::ENTITY_MINECRAFT_HOPPER_MINECART,
                translation::bedrock::ENTITY_HOPPER_MINECART_NAME,
                [],
            ),
            true,
        )
    }

    pub(super) fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.inventory.write_nbt(nbt);
        nbt.put_bool("Enabled", self.enabled.load(Ordering::Relaxed));
    }

    pub(super) fn read_nbt(&self, nbt: &NbtCompound) {
        self.inventory.read_nbt(nbt);
        self.enabled
            .store(nbt.get_bool("Enabled").unwrap_or(true), Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::HopperMinecart;
    use pumpkin_inventory::Inventory;

    #[test]
    fn hopper_minecart_inventory_has_five_slots() {
        assert_eq!(HopperMinecart::new().inventory.size(), 5);
    }
}
