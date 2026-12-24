//! Interfaces that only list the names of a registry.

use std::collections::BTreeMap;

use heck::ToKebabCase;
use serde::Deserialize;
use wit_encoder::{
    Enum, Field, Interface, Record, Type, TypeDef, TypeDefKind, Variant, VariantCase,
};

use crate::assets::{data_ids, read_json};
use crate::names::bare;

use super::render_interface;

/// An entry of a registry that is stored by name.
#[derive(Deserialize)]
struct Entry {
    id: i32,
}

#[derive(Deserialize)]
struct StatisticCategory {
    id: i32,
    entries: BTreeMap<String, Entry>,
}

#[derive(Deserialize)]
struct Named {
    name: String,
}

fn by_id<T>(entries: BTreeMap<String, T>, id: impl Fn(&T) -> i32) -> Vec<String> {
    let mut entries: Vec<_> = entries.into_iter().collect();
    entries.sort_by_key(|(_, entry)| id(entry));
    entries.into_iter().map(|(name, _)| name).collect()
}

fn enumeration<S: AsRef<str>>(name: &str, cases: impl IntoIterator<Item = S>) -> TypeDef {
    let cases = cases
        .into_iter()
        .map(|case| bare(case.as_ref()).to_kebab_case());
    TypeDef::new(
        name.to_owned(),
        TypeDefKind::Enum(Enum::from_iter(cases.map(wit_encoder::EnumCase::new))),
    )
}

/// The name and the content of every file.
pub fn build() -> Vec<(&'static str, String)> {
    let list = |file: &str| read_json::<Vec<String>>(file);
    let keys = |file: &str| read_json::<BTreeMap<String, serde_json::Value>>(file).into_keys();
    let sorted = |file: &str| by_id(read_json(file), |entry: &Entry| entry.id);

    let mut statistics: BTreeMap<String, StatisticCategory> = read_json("stats.json");
    let custom = statistics
        .get_mut("minecraft:custom")
        .expect("there are custom statistics");
    let custom = by_id(std::mem::take(&mut custom.entries), |entry| entry.id);

    [
        (
            "attributes",
            vec![
                enumeration("attribute", sorted("attributes.json")),
                enumeration(
                    "modifier-operation",
                    ["add", "multiply-base", "multiply-total"],
                ),
                attribute_modifier(),
            ],
        ),
        (
            "biomes",
            vec![enumeration("biome", data_ids("worldgen/biome"))],
        ),
        (
            "damage-types",
            vec![enumeration("damage-type", data_ids("damage_type"))],
        ),
        (
            "data-components",
            vec![enumeration("data-component", data_components())],
        ),
        (
            "entity-statuses",
            vec![enumeration("entity-status", keys("entity_statuses.json"))],
        ),
        (
            "entity-types",
            vec![enumeration("entity-type", keys("entities.json"))],
        ),
        (
            "game-events",
            vec![enumeration(
                "game-event",
                read_json::<Vec<Named>>("game_event.json")
                    .into_iter()
                    .map(|event| event.name),
            )],
        ),
        (
            "game-rules",
            vec![
                enumeration("game-rule", keys("game_rules.json")),
                game_rule_value(),
            ],
        ),
        (
            "particles",
            vec![enumeration("particle", list("particles.json"))],
        ),
        (
            "potions",
            vec![enumeration("potion-type", sorted("potion.json"))],
        ),
        ("screens", vec![enumeration("screen", list("screens.json"))]),
        (
            "sounds",
            vec![
                enumeration("sound-category", list("sound_category.json")),
                enumeration("sound", list("sounds.json")),
            ],
        ),
        (
            "status-effect",
            vec![
                enumeration("status-effect-type", sorted("effect.json")),
                status_effect_instance(),
            ],
        ),
        (
            "statistics",
            vec![
                enumeration(
                    "statistic-category",
                    by_id(statistics, |category| category.id),
                ),
                enumeration("custom-statistic", custom),
            ],
        ),
    ]
    .into_iter()
    .map(|(name, types)| {
        let mut interface = Interface::new(name);
        for definition in types {
            interface.type_def(definition);
        }
        (name, render_interface(interface))
    })
    .collect()
}

fn data_components() -> Vec<String> {
    use crate::item::data_component::DataComponentValue;
    let components: BTreeMap<String, DataComponentValue> = read_json("data_component.json");
    let mut components: Vec<_> = components.into_iter().collect();
    components.sort_by_key(|(_, component)| component.id());
    components.into_iter().map(|(name, _)| name).collect()
}

fn attribute_modifier() -> TypeDef {
    let record = Record::new([
        Field::new("id", Type::String),
        Field::new("amount", Type::F64),
        Field::new("operation", Type::named("modifier-operation")),
    ]);
    TypeDef::new("attribute-modifier", TypeDefKind::Record(record))
}

fn status_effect_instance() -> TypeDef {
    let mut duration = Field::new("duration", Type::U32);
    duration.set_docs(Some("In ticks. 4294967295 never ends."));
    let record = Record::new([
        Field::new("effect-type", Type::named("status-effect-type")),
        duration,
        Field::new("amplifier", Type::U8),
        Field::new("ambient", Type::Bool),
        Field::new("show-particles", Type::Bool),
        Field::new("show-icon", Type::Bool),
    ]);
    TypeDef::new("status-effect-instance", TypeDefKind::Record(record))
}

fn game_rule_value() -> TypeDef {
    let mut variant = Variant::empty();
    variant.case(VariantCase::value("int", Type::S32));
    variant.case(VariantCase::value("bool", Type::Bool));
    TypeDef::new("game-rule-value", TypeDefKind::Variant(variant))
}
