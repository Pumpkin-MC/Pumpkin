use std::cell::RefCell;
use std::sync::{Arc, Mutex, RwLock};

use pumpkin_data::data_component_impl::ContainerLootImpl;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;

use crate::block::entities::BlockEntity;
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::plugin::api::events::world::loot_generate::LootGenerateEvent;
use crate::world::World;
use crate::world::loot::{
    LootContextParameters, LootUnpackGate, generate_loot_with_optional_seed,
    unpack_loot_fields_with_gate,
};

pub fn read_pending_loot(nbt: &NbtCompound) -> Option<ContainerLootImpl> {
    Some(ContainerLootImpl {
        loot_table: nbt.get_string("LootTable")?.to_owned(),
        seed: nbt.get_numeric_long("LootTableSeed").unwrap_or(0),
    })
}

pub fn write_pending_loot(
    loot_table: &Mutex<Option<ContainerLootImpl>>,
    nbt: &mut NbtCompound,
) -> bool {
    let pending = loot_table
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let Some(loot) = pending else {
        return false;
    };
    nbt.put_string("LootTable", loot.loot_table);
    if loot.seed != 0 {
        nbt.put_long("LootTableSeed", loot.seed);
    }
    true
}

thread_local! {
    /// Containers (world address, position) whose `LootGenerateEvent` is being handled on this thread.
    static LOOT_EVENT_DISPATCH: RefCell<Vec<(usize, BlockPos)>> = const { RefCell::new(Vec::new()) };
}

/// Keeps a container in [`LOOT_EVENT_DISPATCH`] while its event fires, also if a handler panics.
struct LootEventDispatch;

impl LootEventDispatch {
    fn enter(container: (usize, BlockPos)) -> Self {
        LOOT_EVENT_DISPATCH.with_borrow_mut(|containers| containers.push(container));
        Self
    }
}

impl Drop for LootEventDispatch {
    fn drop(&mut self) {
        LOOT_EVENT_DISPATCH.with_borrow_mut(Vec::pop);
    }
}

fn event_key(world: &World, position: BlockPos) -> (usize, BlockPos) {
    (std::ptr::from_ref(world) as usize, position)
}

fn dispatch_contains(key: (usize, BlockPos)) -> bool {
    LOOT_EVENT_DISPATCH.with_borrow(|containers| containers.contains(&key))
}

/// Vanilla `RandomizableContainer.unpackLootTable`: fills the container from its pending loot table once.
pub fn unpack_loot_table(world: &World, entity: &Arc<dyn BlockEntity>, player: Option<&Player>) {
    // Fired before the loot lock -> a handler reading this container would unpack it again.
    // A cancel still clears the key, the container just stays empty.
    // TODO let `LootGenerateEvent` carry the container, context and generated items so a plugin can edit the loot.
    let key = event_key(world, entity.get_position());
    // A handler reading this container lands here again: it stays packed, the outer call decides.
    if dispatch_contains(key) {
        return;
    }
    let reservation = match entity.loot_unpack_gate() {
        Some(gate) => match gate.try_reserve_dispatch() {
            Some(guard) => Some(guard),
            None => return,
        },
        None => None,
    };
    let cancelled_key = entity.loot_table_key().filter(|loot_key| {
        let _dispatch = LootEventDispatch::enter(key);
        world.cancelled_by_plugin(|| LootGenerateEvent::new(loot_key.clone()))
    });
    let mut unpacked = None;
    entity.unpack_loot_table_with(&mut |loot_key, seed| {
        // The cancel only covers the key the event saw.
        let items = if cancelled_key.as_deref() == Some(loot_key.as_str()) {
            Vec::new()
        } else {
            generate_container_loot(world, entity.get_position(), player, &loot_key, seed)
        };
        unpacked = Some(loot_key);
        items
    });
    drop(reservation);
    // Outside the loot lock: advancement handlers must not run while it is held.
    // TODO vanilla `CriteriaTriggers.GENERATE_LOOT` runs before `setLootTable(null)` and `LootTable.fill`.
    if let (Some(player), Some(loot_key)) = (player, unpacked) {
        player.trigger_advancement(
            crate::entity::player::advancement::trigger::AdvancementTrigger::PlayerGeneratesContainerLoot {
                loot_table_id: loot_key,
            },
        );
    }
}

/// Same unpack protocol for block entities that own their loot fields directly and can only
/// borrow themselves, such as a container's `Inventory` methods.
pub fn unpack_loot_fields<const N: usize>(
    world: &World,
    position: BlockPos,
    loot_table: &Mutex<Option<ContainerLootImpl>>,
    items: &RwLock<[ItemStack; N]>,
    player: Option<&Player>,
    gate: &LootUnpackGate,
) -> bool {
    let key = event_key(world, position);
    if dispatch_contains(key) {
        return false;
    }
    if gate.is_unpacking() {
        gate.wait();
        return false;
    }
    let pending = loot_table
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(loot) = pending.as_ref() else {
        return false;
    };
    // Non-waiting per-container reservation; readers that see it return the unopened state.
    let Some(dispatch_reservation) = gate.try_reserve_dispatch() else {
        return false;
    };
    let pending_key = loot.loot_table.clone();
    drop(pending);
    let cancelled = {
        let _dispatch = LootEventDispatch::enter(key);
        world.cancelled_by_plugin(|| LootGenerateEvent::new(pending_key.clone()))
    };
    let unpacked = unpack_loot_fields_with_gate(loot_table, items, gate, |loot_key, seed| {
        if cancelled && pending_key == loot_key {
            Vec::new()
        } else {
            generate_container_loot(world, position, player, &loot_key, seed)
        }
    });
    drop(dispatch_reservation);
    let Some(loot_key) = unpacked else {
        return false;
    };
    if let Some(player) = player {
        player.trigger_advancement(
            crate::entity::player::advancement::trigger::AdvancementTrigger::PlayerGeneratesContainerLoot {
                loot_table_id: loot_key,
            },
        );
    }
    true
}

fn generate_container_loot(
    world: &World,
    position: BlockPos,
    player: Option<&Player>,
    loot_key: &str,
    seed: i64,
) -> Vec<ItemStack> {
    // Vanilla resolves an unknown key to `LootTable.EMPTY`: the key is cleared, nothing is placed.
    let Some(table) = world.get_loot_table(loot_key) else {
        return Vec::new();
    };
    let params = LootContextParameters {
        world: Some(world),
        // Vanilla `ORIGIN` is `Vec3.atCenterOf` of the container being unpacked.
        position: Some(position.to_centered_f64()),
        this_entity: player.map(|player| player as &dyn EntityBase),
        luck: player.map_or(0.0, |player| {
            player
                .living_entity
                .get_attribute_value(&pumpkin_data::attributes::Attributes::LUCK) as f32
        }),
        ..Default::default()
    };
    generate_loot_with_optional_seed(world, loot_key, &table, seed, &params, false)
}
