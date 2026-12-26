//! What the dispensers do with the items a mod gives a behaviour of its own.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, Mutex, PoisonError},
};

use pumpkin_core::block::blocks::redstone::dispenser::DISPENSE_HOOK;
use pumpkin_core::world::World;
use pumpkin_data::{item::Item, item_stack::ItemStack};
use pumpkin_util::math::position::BlockPos;

use super::{MODULE, Object, add, argument, items, reclaimable, together, values};

/// The behaviours by their item, the last one registered counting.
static BEHAVIOURS: Mutex<Vec<(u16, i64)>> = Mutex::new(Vec::new());

pub(super) fn install() {
    let _ = DISPENSE_HOOK.set(dispense);
}

pub(super) fn serve((class, name): (&str, &str), this: Option<&Object>, arguments: &[i64]) -> Option<Option<i64>> {
    Some(match (class, name, this) {
        ("DispenserBlock", "registerBehavior", _) => (|| {
            let item = items::item_id(&argument(arguments[0])?)?;
            pumpkin_hybrid_compat::aot::general_runtime::retain_word(arguments[1]);
            BEHAVIOURS.lock().unwrap_or_else(PoisonError::into_inner).push((item, arguments[1]));
            Some(0)
        })(),
        ("BlockSource", part, Some(Object::Dispenser(world, at))) => match part {
            "instanceof" => Some(1),
            "level" => Some(add(Object::World(world.clone()))),
            "pos" => Some(add(Object::Pos(at.0.x, at.0.y, at.0.z))),
            "state" => Some(add(Object::State(world.get_block_state_id(at).as_raw()))),
            // shortcut: no block entity, so what a behaviour would put back in the dispenser
            // drops beside it; give it when the engine's containers can be a mod's.
            "blockEntity" => Some(0),
            _ => return None,
        },
        _ => return None,
    })
}

/// What is left of the stack a dispenser gave out; `None` where vanilla's behaviour goes on.
fn dispense(world: &Arc<World>, at: &BlockPos, stack: &ItemStack) -> Option<ItemStack> {
    let item = stack.item.id;
    let behaviour = BEHAVIOURS.lock().unwrap_or_else(PoisonError::into_inner).iter().rev().find(|(id, _)| *id == item).map(|(_, word)| *word)?;
    let left = reclaimable(MODULE.get()?, || {
        together(|| {
            let source = add(Object::Dispenser(world.clone(), *at));
            let given = add(Object::Stack(Rc::new(RefCell::new(stack.clone()))));
            let of = "(Ljava/lang/Object;Ljava/lang/Object;Lnet/minecraft/world/item/ItemStack;)Ljava/lang/Object;";
            let left = values::helper("dispensed", of, &[behaviour, source, given])?;
            items::with_stack(&argument(left)?, Clone::clone)
        })
    });
    let left = left.ok().flatten()?;
    // The mod's behaviour takes the place of vanilla's where there is none: of what mods give
    // one, only the water bottle has.
    // shortcut: by name; ask the engine when a mod adds to another item.
    (left.item_count != stack.item_count || left.item.id != item || item != Item::POTION.id).then_some(left)
}
