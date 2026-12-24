//! Loot of the mods' code: the pools they add to a table with Fabric's `LootTableEvents.MODIFY`,
//! written as the JSON the engine reads, and the context (`LootParams`) they roll a table with.

use super::{LIFECYCLE, Lifecycle, Object, SERVER, add, argument, bodies, constant, fire, living, values, world, wrap};
use pumpkin_core::{
    entity::EntityBase,
    world::{
        World,
        loot::{LootContextParameters, LootTableHandle, TYPE_SPECIFIC_HOOK, get_loot_table},
    },
};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_util::math::vector3::Vector3;
use serde_json::{Map, Value, json};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, PoisonError, Weak},
};

/// `LootParams` and its builder.
#[derive(Default)]
pub(super) struct Params {
    world: Option<Arc<World>>,
    position: Option<Vector3<f64>>,
    this: Option<Arc<dyn EntityBase>>,
    attacker: Option<Arc<dyn EntityBase>>,
    tool: Option<ItemStack>,
    luck: f32,
}

pub(super) fn install() {
    let _ = TYPE_SPECIFIC_HOOK.set(sub_predicate);
}

/// Lets the mods change a table, given and left as its JSON.
pub(in super::super) fn modify(id: &str, table: &mut Value) {
    if !LIFECYCLE.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|(event, _)| *event == Lifecycle::LootModify) {
        return;
    }
    let built = Rc::new(RefCell::new(std::mem::take(table)));
    // shortcut: the event of Fabric's loot API v2, whose source (vanilla's, a mod's or a
    // pack's) says nothing; give v3's registries and the source when a mod reads them.
    fire(Lifecycle::LootModify, &|| {
        vec![add(Object::ResourceKey(id.to_owned())), add(Object::Loot(built.clone())), add(Object::Inert)]
    });
    *table = built.take();
}

/// A builder's method over its JSON.
fn change(of: &mut Value, name: &str, given: Option<Value>, number: i32) -> Option<()> {
    let fields = of.as_object_mut()?;
    let (key, value) = match name {
        "add" | "withPool" | "pool" => {
            let list = fields.entry(if name == "add" { "entries" } else { "pools" }).or_insert_with(|| json!([]));
            list.as_array_mut()?.push(given?);
            return Some(());
        }
        "setWeight" => ("weight", json!(number)),
        "setQuality" => ("quality", json!(number)),
        "setRolls" => ("rolls", given?),
        "setBonusRolls" => ("bonus_rolls", given?),
        "build" | "unwrap" => return Some(()),
        _ => return None,
    };
    fields.insert(key.to_owned(), value);
    Some(())
}

fn float(word: i64) -> f32 {
    f32::from_bits(word as u32)
}

pub(super) fn serve(class: &str, name: &str, receiver: Option<u64>, this: Option<&Object>, arguments: &[i64]) -> Option<Option<i64>> {
    let ours = matches!(
        class,
        "LootContextParamSets" | "LootContextParams" | "LootParams" | "LootParams$Builder" | "LootPool" | "LootTable"
            | "NestedLootTable" | "UniformGenerator" | "ConstantValue"
    );
    if !ours && !matches!(this, Some(Object::Loot(_))) {
        return None;
    }
    let made = |value: Value| Some(add(Object::Loot(Rc::new(RefCell::new(value)))));
    let given = |at: usize| match argument(*arguments.get(at)?)? {
        Object::Loot(value) => Some(value.borrow().clone()),
        _ => None,
    };
    Some((|| match (class, name) {
        ("LootContextParamSets", _) => Some(constant(Object::Inert, |known| matches!(known, Object::Inert))),
        ("LootContextParams", _) => {
            let field = name.strip_prefix("static.")?;
            Some(constant(Object::LootParam(field.to_owned()), |known| matches!(known, Object::LootParam(other) if other == field)))
        }
        ("LootParams$Builder", "<init>") => {
            let params = Params { world: world(argument(arguments[0])), ..Params::default() };
            Some(add(Object::LootParams(Rc::new(RefCell::new(params)))))
        }
        ("LootParams$Builder" | "LootParams", _) => {
            let Object::LootParams(params) = this? else { return None };
            let mut params = params.borrow_mut();
            match name {
                "withParameter" | "withOptionalParameter" => {
                    let Object::LootParam(which) = argument(arguments[0])? else { return None };
                    let value = arguments[1..].first().copied().filter(|word| *word != 0);
                    let entity = || living::base(&argument(value?)?);
                    // shortcut: a killed entity's or a block's parameters change nothing; keep
                    // them when a mod rolls such a table itself.
                    match which.as_str() {
                        "ORIGIN" => params.position = value.and_then(|word| bodies::point(&[word])),
                        "THIS_ENTITY" => params.this = entity(),
                        "ATTACKING_ENTITY" => params.attacker = entity(),
                        "TOOL" => {
                            params.tool = match value.and_then(argument) {
                                Some(Object::Stack(stack)) => Some(stack.borrow().clone()),
                                _ => None,
                            }
                        }
                        _ => {}
                    }
                }
                "withLuck" => params.luck = float(arguments[0]),
                "create" => {}
                "getLevel" => return Some(add(Object::World(params.world.clone()?))),
                "getLuck" => return Some(params.luck.to_bits().into()),
                _ => return None,
            }
            Some(wrap(receiver?))
        }
        ("LootPool", "lootPool") => made(json!({ "rolls": 1, "entries": [] })),
        ("LootTable", "lootTable") => made(json!({})),
        ("NestedLootTable", "lootTableReference") => match argument(arguments[0])? {
            Object::ResourceKey(id) => made(json!({ "type": "minecraft:loot_table", "value": id })),
            _ => None,
        },
        ("UniformGenerator", "between") => {
            made(json!({ "type": "minecraft:uniform", "min": float(arguments[0]), "max": float(arguments[1]) }))
        }
        ("ConstantValue", "exactly") => made(json!(float(arguments[0]))),
        _ => {
            let Object::Loot(value) = this? else { return None };
            // Every builder is JSON; the module only casts them to what they are.
            if name == "instanceof" {
                return Some(1);
            }
            // An `int` is no object to look up.
            let (object, number) = match (name, arguments) {
                ("setWeight" | "setQuality", &[number]) => (None, number as i32),
                _ => (given(0), 0),
            };
            change(&mut value.borrow_mut(), name, object, number)?;
            Some(wrap(receiver?))
        }
    })())
}

/// The server's table of that name, with what packs and mods give.
pub(super) fn table(id: &str) -> Option<LootTableHandle> {
    match SERVER.get().and_then(Weak::upgrade) {
        Some(server) => server.datapack_manager.get_loot_table(id),
        None => get_loot_table(id),
    }
}

/// Rolls with what a `LootParams` has.
pub(super) fn with_params<R>(word: i64, roll: impl FnOnce(&LootContextParameters<'_>) -> R) -> R {
    let Some(Object::LootParams(params)) = argument(word) else {
        return roll(&LootContextParameters::default());
    };
    let params = params.borrow();
    roll(&LootContextParameters {
        world: params.world.as_deref(),
        position: params.position,
        this_entity: params.this.as_deref(),
        killer_entity: params.attacker.as_deref(),
        tool: params.tool.clone(),
        luck: params.luck,
        ..LootContextParameters::default()
    })
}

/// A mod's `EntitySubPredicate`, as `cobblemon:poke_bobber`'s.
fn sub_predicate(kind: &str, value: &Map<String, Value>, entity: &dyn EntityBase, params: &LootContextParameters<'_>) -> bool {
    let run = || {
        let at = params.position.unwrap_or_else(|| entity.get_entity().pos.load());
        let world = entity.get_entity().world.load_full();
        let words = [
            super::string(kind),
            super::string(&Value::Object(value.clone()).to_string()),
            living::word(entity),
            add(Object::World(world)),
            values::vec3(at.x, at.y, at.z),
        ];
        values::helper("matches", MATCHES, &words)
    };
    let Some(module) = super::MODULE.get() else { return true };
    super::reclaimable(module, || super::together(run)).ok().flatten().is_some_and(|matched| matched != 0)
}

const MATCHES: &str = "(Ljava/lang/String;Ljava/lang/String;Lnet/minecraft/world/entity/Entity;Lnet/minecraft/server/level/ServerLevel;Lnet/minecraft/world/phys/Vec3;)Z";

#[cfg(test)]
mod tests {
    use super::*;

    /// Cobblemon's `LootInjector.injectLootPool`, then the event's `withPool`.
    #[test]
    fn a_mods_pool_joins_the_table_as_json() {
        let mut entry = json!({ "type": "minecraft:loot_table", "value": "a:b" });
        change(&mut entry, "setWeight", None, 3).unwrap();
        let mut pool = json!({ "rolls": 1, "entries": [] });
        change(&mut pool, "add", Some(entry), 0).unwrap();
        change(&mut pool, "setBonusRolls", Some(json!(2.0)), 0).unwrap();
        let mut table = json!({ "type": "minecraft:chest", "pools": [{}] });
        change(&mut table, "withPool", Some(pool), 0).unwrap();
        assert_eq!(
            table,
            json!({ "type": "minecraft:chest", "pools": [{}, {
                "rolls": 1,
                "bonus_rolls": 2.0,
                "entries": [{ "type": "minecraft:loot_table", "value": "a:b", "weight": 3 }],
            }] })
        );
        assert!(change(&mut table, "apply", None, 0).is_none());
    }
}
