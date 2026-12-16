//! The registry key lists plugins resolve to server-assigned ids at runtime.

use std::{collections::BTreeMap, fmt::Write, fs, path::Path};

use heck::ToUpperCamelCase;

use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::Value;

/// A registry whose entries cross the plugin API as ids, with its keys in vanilla id order.
pub struct RegistryKeys {
    /// The vanilla registry key, such as `minecraft:sound_event`.
    pub registry: &'static str,
    /// The Rust enum the SDK generates for it, such as `Sound`.
    pub sdk_enum: &'static str,
    pub keys: Vec<String>,
}

fn qualify(key: &str) -> String {
    if key.contains(':') {
        key.to_owned()
    } else {
        format!("minecraft:{key}")
    }
}

fn read_json<T: for<'de> Deserialize<'de>>(file: &str) -> T {
    let path = Path::new("../../assets").join(file);
    serde_json::from_str(&fs::read_to_string(&path).unwrap())
        .unwrap_or_else(|e| panic!("Failed to parse {}: {e}", path.display()))
}

fn datapack_dir(dir: &str) -> Vec<String> {
    let path = Path::new("../../assets/datapack/data/minecraft").join(dir);
    let mut names: Vec<String> = fs::read_dir(&path)
        .unwrap_or_else(|_| panic!("Missing {}", path.display()))
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "json"))
        .map(|e| e.path().file_stem().unwrap().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names.iter().map(|n| qualify(n)).collect()
}

fn by_id<T>(map: impl IntoIterator<Item = (String, T)>, id: impl Fn(&T) -> i64) -> Vec<String> {
    let mut entries: Vec<(String, T)> = map.into_iter().collect();
    entries.sort_by_key(|(_, v)| id(v));
    entries.into_iter().map(|(k, _)| qualify(&k)).collect()
}

#[derive(Deserialize)]
struct WithId {
    id: i64,
}

#[derive(Deserialize)]
struct StatType {
    id: i64,
    entries: IndexMap<String, WithId>,
}

#[derive(Deserialize)]
struct Named {
    name: String,
}

pub fn build() -> Vec<RegistryKeys> {
    let list = |file: &str| -> Vec<String> {
        read_json::<Vec<String>>(file)
            .iter()
            .map(|k| qualify(k))
            .collect()
    };
    let stats: IndexMap<String, StatType> = read_json("stats.json");
    let custom_stats = stats
        .get("minecraft:custom")
        .map(|custom| {
            by_id(
                custom.entries.iter().map(|(k, v)| (k.clone(), v.id)),
                |id| *id,
            )
        })
        .unwrap_or_default();
    let stat_types = by_id(stats.into_iter().map(|(k, v)| (k, v.id)), |id| *id);
    let entity_types: BTreeMap<String, WithId> = read_json("entities.json");
    let data_components: BTreeMap<String, WithId> = read_json("data_component.json");
    let attributes: BTreeMap<String, WithId> = read_json("attributes.json");
    let potions: BTreeMap<String, WithId> = read_json("potion.json");
    let game_rules: IndexMap<String, Value> = read_json("game_rules.json");
    let game_events: Vec<Named> = read_json("game_event.json");

    vec![
        RegistryKeys {
            registry: "minecraft:attribute",
            sdk_enum: "Attribute",
            keys: by_id(attributes, |v| v.id),
        },
        RegistryKeys {
            registry: "minecraft:custom_stat",
            sdk_enum: "CustomStatistic",
            keys: custom_stats,
        },
        RegistryKeys {
            registry: "minecraft:damage_type",
            sdk_enum: "DamageType",
            keys: datapack_dir("damage_type"),
        },
        RegistryKeys {
            registry: "minecraft:data_component_type",
            sdk_enum: "DataComponent",
            keys: by_id(data_components, |v| v.id),
        },
        RegistryKeys {
            registry: "minecraft:enchantment",
            sdk_enum: "Enchantment",
            keys: datapack_dir("enchantment"),
        },
        RegistryKeys {
            registry: "minecraft:entity_type",
            sdk_enum: "EntityType",
            keys: by_id(entity_types, |v| v.id),
        },
        RegistryKeys {
            registry: "minecraft:game_event",
            sdk_enum: "GameEvent",
            keys: game_events.iter().map(|e| qualify(&e.name)).collect(),
        },
        RegistryKeys {
            registry: "minecraft:game_rule",
            sdk_enum: "GameRule",
            keys: game_rules.keys().map(|k| qualify(k)).collect(),
        },
        RegistryKeys {
            registry: "minecraft:menu",
            sdk_enum: "Screen",
            keys: list("screens.json"),
        },
        RegistryKeys {
            registry: "minecraft:particle_type",
            sdk_enum: "Particle",
            keys: list("particles.json"),
        },
        RegistryKeys {
            registry: "minecraft:potion",
            sdk_enum: "PotionType",
            keys: by_id(potions, |v| v.id),
        },
        RegistryKeys {
            registry: "minecraft:sound_event",
            sdk_enum: "Sound",
            keys: list("sounds.json"),
        },
        RegistryKeys {
            registry: "minecraft:stat_type",
            sdk_enum: "StatisticCategory",
            keys: stat_types,
        },
        RegistryKeys {
            registry: "minecraft:worldgen/biome",
            sdk_enum: "Biome",
            keys: datapack_dir("worldgen/biome"),
        },
    ]
}

/// The Rust SDK's registry enums, as `registry_enum!` invocations.
pub fn build_sdk(registries: &[RegistryKeys]) -> String {
    let mut out = String::from(
        "//! Generated by `pumpkin-codegen` from the vanilla data in `assets/`. Do not edit.\n\n\
         use super::registry_enum;\n",
    );
    for registry in registries {
        write!(
            out,
            "\nregistry_enum! {{\n    /// An entry of the `{}` registry.\n    {} = \"{}\" {{\n",
            registry.registry, registry.sdk_enum, registry.registry
        )
        .unwrap();
        let mut seen = std::collections::HashSet::new();
        for (index, key) in registry.keys.iter().enumerate() {
            let path = key.strip_prefix("minecraft:").unwrap_or(key);
            let variant = path.replace(['.', '/'], "_").to_upper_camel_case();
            assert!(
                seen.insert(variant.clone()),
                "{variant} is in {} twice",
                registry.registry
            );
            writeln!(out, "        {index} {variant} = \"{key}\",").unwrap();
        }
        out.push_str("    }\n}\n");
    }
    out
}
