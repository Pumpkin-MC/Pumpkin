use super::biomes::FabricBiome;
use super::carvers::{BuiltinCarver, FabricCarver};
use super::damage_types::FabricDamageType;
use super::density::{NoiseRegistry, is_builtin_noise_settings, resource_id};
use super::dialogs::FabricDialog;
use super::enchantments::FabricEnchantment;
use super::features::{
    FabricConfiguredFeature, FeatureDefinition, FeaturePredicate, PlacedDefinition, bounds,
    deserialize_int_provider,
};
use super::filament::FilamentBlock;
use super::filament_entity::{FilamentEntity, FilamentModel, ModelFormat};
use super::filament_item::FilamentItem;
use super::functions::{FunctionPack, parse_function};
use super::jigsaw_resources::{FabricProcessorList, FabricTemplatePool};
use super::jigsaw_structure::FabricStructure;
use super::tags::{
    TagDefinition, biome_tag_name, block_tag_name, resource_name, valid_resource_id,
    worldgen_resource_name,
};
use super::{
    Definition, DimensionDefinition, DimensionProperties, overlays::active_directories, read_json,
    read_resource, read_resource_with_limit,
};
use super::{FabricAdvancement, FabricStructureSet};
use crate::aot::fabric_command::{FabricCommand, inspect_entrypoints};
use crate::checksum::digest;
use crate::{
    Result,
    jar_reader::{JarReader, read_fabric_metadata},
};
use pumpkin_nbt::nbt_compress::read_gzip_compound_tag;
use pumpkin_util::{
    HeightMap,
    math::int_provider::IntProvider,
    y_offset::{AboveBottom, Absolute, BelowTop, RelativeToSeaLevel, YOffset},
};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeMap, io::Cursor, num::NonZeroU32, path::Path};
use zip::ZipArchive;

const PLACED_FEATURE_PREFIX: &str = "worldgen/placed_feature/";
const FEATURE_PREFIX: &str = "worldgen/feature/";
const LOOT_PREFIX: &str = "loot_table/";
const FUNCTION_LIMIT: u64 = 128 * 1024;
const STRUCTURE_TEMPLATE_LIMIT: u64 = 16 * 1024 * 1024;
const FEATURE_LIMIT: u64 = 64 * 1024;
const NOISE_SETTINGS_LIMIT: u64 = 64 * 1024;
// Flat Savanna's overworld offset and flat_amount splines are 60-66 KiB.
const DENSITY_FUNCTION_LIMIT: u64 = 128 * 1024;
const MATERIAL_RULE_LIMIT: u64 = 64 * 1024;
const ADVANCEMENT_LIMIT: u64 = 128 * 1024;
const LOOT_TABLE_LIMIT: u64 = 128 * 1024;
const ENCHANTMENT_LIMIT: u64 = 128 * 1024;

fn read_feature_json(
    archive: &mut ZipArchive<impl std::io::Read + std::io::Seek>,
    entry: &str,
) -> Result<Value> {
    let mut value: Value = serde_json::from_slice(&read_resource_with_limit(archive, entry, FEATURE_LIMIT)?)
        .map_err(|error| format!("{entry}: {error}"))?;
    super::repurposed_features::wrap(&mut value);
    if let Some(namespace) = CODE_NAMESPACE.with(|code| code.borrow().clone()) {
        wrap_code_features(&mut value, &namespace);
    }
    Ok(value)
}

/// Puts back the namespace an outer read had when the code mod's data is read.
struct CodeNamespace(Option<String>);

impl Drop for CodeNamespace {
    fn drop(&mut self) {
        let previous = self.0.take();
        CODE_NAMESPACE.with(|code| code.replace(previous));
    }
}

thread_local! {
    /// The namespace of the code mod whose data is being read: its feature types are the
    /// ones its initializer registers.
    static CODE_NAMESPACE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

fn is_code_id(id: &str, namespace: &str) -> bool {
    id.split_once(':')
        .is_some_and(|(space, _)| space == namespace)
}

fn wrap_code_placement(item: &mut Value, namespace: &str) {
    let Some(object) = item.as_object_mut() else {
        wrap_code_features(item, namespace);
        return;
    };
    for inner in object.values_mut() {
        wrap_code_features(inner, namespace);
    }
    let kind = object
        .get("type")
        .and_then(Value::as_str)
        .filter(|kind| is_code_id(kind, namespace))
        .map(str::to_owned);
    if let Some(kind) = kind {
        let mut config = std::mem::take(object);
        config.remove("type");
        object.insert("type".to_owned(), "pumpkin:code_placement".into());
        object.insert("placement".to_owned(), kind.into());
        object.insert("config".to_owned(), Value::Object(config));
    }
}

fn flatten_1_21_feature_configs(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(flatten_1_21_feature_configs),
        Value::Object(object) => {
            for inner in object.values_mut() {
                flatten_1_21_feature_configs(inner);
            }
            if object
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| !kind.starts_with("pumpkin:code_"))
                && object
                    .get("processor_type")
                    .and_then(Value::as_str)
                    .is_none_or(|kind| !kind.starts_with("pumpkin:code_"))
                && let Some(Value::Object(config)) = object.remove("config")
            {
                for (key, val) in config {
                    object.entry(key).or_insert(val);
                }
            }
        }
        _ => {}
    }
}

/// Wraps each feature, placement modifier, or processor of a type in the code mod's namespace, at
/// any depth, in `pumpkin:code_*` envelopes.
fn wrap_code_features(value: &mut Value, namespace: &str) {
    match value {
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| wrap_code_features(item, namespace)),
        Value::Object(object) => {
            for (key, inner) in object.iter_mut() {
                if key == "placement"
                    && let Value::Array(items) = inner
                {
                    items
                        .iter_mut()
                        .for_each(|item| wrap_code_placement(item, namespace));
                } else {
                    wrap_code_features(inner, namespace);
                }
            }
            if let Some(kind) = object
                .get("processor_type")
                .and_then(Value::as_str)
                .filter(|kind| is_code_id(kind, namespace))
                .map(str::to_owned)
            {
                let mut config = std::mem::take(object);
                config.remove("processor_type");
                object.insert(
                    "processor_type".to_owned(),
                    "pumpkin:code_processor".into(),
                );
                object.insert("processor".to_owned(), kind.into());
                object.insert("config".to_owned(), Value::Object(config));
                return;
            }
            if let Some(kind) = object
                .get("type")
                .and_then(Value::as_str)
                .filter(|kind| is_code_id(kind, namespace))
                .map(str::to_owned)
            {
                // Features carry `config`; predicates (outside `placement` arrays) carry inline fields.
                if object.contains_key("config") {
                    let config = object.remove("config").unwrap_or(Value::Null);
                    object.clear();
                    object.insert("type".to_owned(), "pumpkin:code_feature".into());
                    object.insert("feature".to_owned(), kind.into());
                    object.insert("config".to_owned(), config);
                } else {
                    let mut config = std::mem::take(object);
                    config.remove("type");
                    object.insert("type".to_owned(), "pumpkin:code_predicate".into());
                    object.insert("predicate".to_owned(), kind.into());
                    object.insert("config".to_owned(), Value::Object(config));
                }
            }
        }
        _ => {}
    }
}

/// Wraps any advancement criterion trigger in the code mod's namespace as
/// `{"trigger": "pumpkin:code_trigger", "code_trigger": trigger, "conditions": …}`.
fn wrap_code_triggers(value: &mut Value, namespace: &str) {
    let Some(criteria) = value.get_mut("criteria").and_then(Value::as_object_mut) else {
        return;
    };
    for criterion in criteria.values_mut() {
        let Some(object) = criterion.as_object_mut() else {
            continue;
        };
        let Some(kind) = object
            .get("trigger")
            .and_then(Value::as_str)
            .filter(|kind| is_code_id(kind, namespace))
            .map(str::to_owned)
        else {
            continue;
        };
        let conditions = object
            .remove("conditions")
            .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
        object.clear();
        object.insert("trigger".to_owned(), "pumpkin:code_trigger".into());
        object.insert("code_trigger".to_owned(), kind.into());
        object.insert("conditions".to_owned(), conditions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::File, io::Write};

    #[test]
    fn evaluates_fml_load_conditions() {
        let _loaded = LoadedMods(LOADED_MODS.with(|loaded| {
            loaded.replace(Some(["minecraft", "present"].map(str::to_owned).into()))
        }));
        let holds = |conditions: Value| loads(&serde_json::json!({ "neoforge:conditions": conditions })).unwrap();
        let loaded = |id: &str| serde_json::json!({ "type": "neoforge:mod_loaded", "modid": id });
        assert!(loads(&serde_json::json!({ "type": "minecraft:crafting_shaped" })).unwrap());
        assert!(holds(serde_json::json!([loaded("present")])));
        assert!(!holds(serde_json::json!([loaded("absent")])));
        assert!(holds(serde_json::json!([{ "type": "neoforge:not", "value": loaded("absent") }])));
        assert!(!holds(serde_json::json!([{ "type": "neoforge:and", "values": [loaded("present"), loaded("absent")] }])));
        assert!(holds(serde_json::json!([{ "type": "neoforge:or", "values": [loaded("absent"), loaded("present")] }])));
        assert!(!loads(&serde_json::json!({ "forge:conditions": [{ "type": "forge:false" }] })).unwrap());
        assert!(loads(&serde_json::json!({ "neoforge:conditions": [{ "type": "neoforge:tag_empty" }] })).is_err());
    }

    #[test]
    fn evaluates_fabric_load_conditions_over_neoforge_conditions() {
        let _loaded = LoadedMods(LOADED_MODS.with(|loaded| {
            loaded.replace(Some(["minecraft", "present"].map(str::to_owned).into()))
        }));
        let present = serde_json::json!({
            "fabric:load_conditions": [{ "condition": "fabric:all_mods_loaded", "values": ["present"] }],
            "neoforge:conditions": [{ "type": "neoforge:false" }]
        });
        assert!(loads_for_loader(&present, true).unwrap());
        assert!(!loads_for_loader(&present, false).unwrap());
        let neoforge_only = serde_json::json!({
            "fabric:load_conditions": [{ "condition": "fabric:not", "value": { "condition": "fabric:true" } }],
            "neoforge:conditions": [{ "type": "neoforge:mod_loaded", "modid": "present" }]
        });
        assert!(!loads_for_loader(&neoforge_only, true).unwrap());
        assert!(loads_for_loader(&neoforge_only, false).unwrap());
    }

    #[test]
    fn hoists_inline_pool_features_into_placed_features() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("pool.jar");
        let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        jar.start_file("fabric.mod.json", options).unwrap();
        jar.write_all(br#"{"schemaVersion":1,"id":"example","version":"1"}"#)
            .unwrap();
        jar.start_file("data/example/worldgen/template_pool/column.json", options)
            .unwrap();
        jar.write_all(br#"{"fallback":"minecraft:empty","elements":[{"weight":1,"element":{
            "element_type":"minecraft:list_pool_element","projection":"rigid","elements":[
                {"element_type":"minecraft:feature_pool_element","projection":"rigid",
                 "feature":{"feature":"minecraft:oak","placement":[{"type":"minecraft:offset","x":0,"y":-1,"z":0}]}},
                {"element_type":"minecraft:feature_pool_element","projection":"rigid","feature":"minecraft:pine"}]}}]}"#)
            .unwrap();
        jar.finish().unwrap();
        let data = fabric_worldgen(&path).unwrap().unwrap();
        let [placed] = data.placed_features.as_slice() else {
            panic!("expected one hoisted placement");
        };
        assert_eq!(placed.name, "pumpkin_hybrid_pool:example/column/0");
        let mut references = Vec::new();
        data.template_pools["example:column"]
            .visit_references(&mut |registry, id| references.push((registry, id.to_owned())));
        assert!(references.contains(&("placed_feature", placed.name.clone())));
        assert!(references.contains(&("placed_feature", "minecraft:pine".to_owned())));
    }

    #[test]
    fn vertical_anchor_offsets_use_vanilla_range() {
        let anchor = |json: &str| {
            serde_json::from_str::<VerticalAnchor>(json)
                .unwrap()
                .validate()
        };
        assert!(anchor(r#"{"below_top":150}"#).is_ok());
        assert!(anchor(r#"{"above_bottom":-2032}"#).is_ok());
        assert!(anchor(r#"{"above_bottom":2032}"#).is_err());
    }

    #[test]
    fn discovers_trim_pattern_registries_by_resource_path() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("renamed.jar");
        let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        jar.start_file("fabric.mod.json", options).unwrap();
        jar.write_all(br#"{"schemaVersion":1,"id":"armors","version":"1"}"#)
            .unwrap();
        jar.start_file("data/example/trim_pattern/armor/stripes.json", options)
            .unwrap();
        jar.write_all(br#"{"asset_id":"example:stripe_texture","decal":true,"description":{"translate":"armor.stripes"}}"#)
            .unwrap();
        jar.finish().unwrap();
        let worldgen = fabric_worldgen(&path).unwrap().unwrap();
        assert_eq!(
            worldgen.trim_patterns["example:armor/stripes"]["asset_id"],
            "example:stripe_texture"
        );
    }

    #[test]
    fn discovers_structure_tags_from_a_data_only_fabric_jar() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("structures.jar");
        let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        jar.start_file("fabric.mod.json", options).unwrap();
        jar.write_all(br#"{"schemaVersion":1,"id":"structures","version":"1"}"#)
            .unwrap();
        jar.start_file(
            "data/example/tags/worldgen/structure/nested/ruins.json",
            options,
        )
        .unwrap();
        jar.write_all(br##"{"values":["#minecraft:ocean_ruin"]}"##)
            .unwrap();
        jar.finish().unwrap();

        let worldgen = fabric_worldgen(&path).unwrap().unwrap();
        let tag = &worldgen.structure_tags[0];
        assert_eq!(tag.name, "example:nested/ruins");
        assert_eq!(tag.values[0].parts(), ("#minecraft:ocean_ruin", true));
    }

    #[test]
    fn discovers_entity_type_tags_with_nested_and_optional_members() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("renamed.jar");
        let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (name, body) in [
            (
                "fabric.mod.json",
                r#"{"schemaVersion":1,"id":"entity_tags_probe","version":"1"}"#,
            ),
            (
                "data/example/tags/entity_type/nested/creatures.json",
                r##"{"values":["#example:members",{"id":"example:optional","required":false}]}"##,
            ),
        ] {
            jar.start_file(name, options).unwrap();
            jar.write_all(body.as_bytes()).unwrap();
        }
        jar.finish().unwrap();
        let worldgen = fabric_worldgen(&path).unwrap().unwrap();
        let tag = &worldgen.entity_type_tags[0];
        assert_eq!(tag.name, "example:nested/creatures");
        assert_eq!(tag.values[0].parts(), ("#example:members", true));
        assert_eq!(tag.values[1].parts(), ("example:optional", false));
    }

    #[test]
    fn discovers_filament_items_by_declared_id_and_preserves_components() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("renamed.jar");
        let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (entry, body) in [
            (
                "fabric.mod.json",
                r#"{"schemaVersion":1,"id":"item_example","version":"1.0"}"#,
            ),
            (
                "data/example/filament/item/material.json",
                r#"{"id":"another:material"}"#,
            ),
            (
                "data/example/filament/item/nested/tonic.json",
                r#"{
                    "id":"another:tonic",
                    "item_resource":{"models":{"default":"another:item/tonic"}},
                    "properties":{"stack_size":16},
                    "components":{"minecraft:food":{"nutrition":5,"saturation":6.0,"can_always_eat":true}}
                }"#,
            ),
        ] {
            jar.start_file(entry, options).unwrap();
            jar.write_all(body.as_bytes()).unwrap();
        }
        jar.finish().unwrap();
        let inventory = fabric_worldgen(&path).unwrap().unwrap();
        assert_eq!(inventory.filament_items.len(), 2);
        assert_eq!(
            inventory.filament_items["another:material"]
                .properties
                .stack_size,
            64
        );
        let item = &inventory.filament_items["another:tonic"];
        assert_eq!(item.properties.stack_size, 16);
        assert_eq!(
            item.item_resource.as_ref().unwrap().models["default"],
            "another:item/tonic"
        );
        assert_eq!(item.components["minecraft:food"]["nutrition"], 5);
    }

    #[test]
    fn discovers_filament_entities_and_models_from_the_jar() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("entities.jar");
        let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (entry, body) in [
            (
                "fabric.mod.json",
                r#"{"schemaVersion":1,"id":"entity_example","version":"1.0"}"#,
            ),
            (
                "data/example/filament/entity/nested/creature.json",
                r#"{
                "id":"example:walker","entity_type":"block_display",
                "animation":{"model":"example:walker","idle_animation":"idle"},
                "properties":{"category":"monster","size":[1,0.5]},
                "attributes":{"minecraft:max_health":10},
                "goals":[{"type":"look_at_mob_goal","priority":8,"target":"player"}]
            }"#,
            ),
            (
                "data/example/filament/model/nested/walker.ajblueprint",
                "{}",
            ),
        ] {
            jar.start_file(entry, options).unwrap();
            jar.write_all(body.as_bytes()).unwrap();
        }
        jar.finish().unwrap();
        let inventory = fabric_worldgen(&path).unwrap().unwrap();
        let entity = &inventory.filament_entities["example:walker"];
        assert_eq!(entity.entity_type, "minecraft:block_display");
        assert_eq!(entity.properties.size, [1.0, 0.5]);
        assert_eq!(entity.attributes["minecraft:max_health"], 10.0);
        assert_eq!(entity.goals[0].priority, 8);
        assert_eq!(entity.goals[0].parameters["target"], "player");
        let model = &inventory.filament_models[&entity.animation.as_ref().unwrap().model];
        assert_eq!(model.format, ModelFormat::AnimatedJavaBlueprint);
        assert_eq!(
            model.entry,
            "data/example/filament/model/nested/walker.ajblueprint"
        );
    }

    #[test]
    fn discovers_dotted_and_nested_dimension_resources() {
        assert_eq!(
            dimension_entry("data/backrooms/dimension/level_0.9.json"),
            Some(("backrooms", "dimension", "level_0.9"))
        );
        assert_eq!(
            dimension_entry("data/example.world/dimension_type/rooms/entry.json"),
            Some(("example.world", "dimension_type", "rooms/entry"))
        );
        for path in [
            "data/../dimension/level.json",
            "data/example/dimension/../level.json",
            "data/example/dimension/rooms//entry.json",
            "data/minecraft/dimension/unknown.json",
        ] {
            assert_eq!(dimension_entry(path), None, "{path}");
        }
    }

    #[test]
    fn flat_generation_accepts_default_and_explicit_structure_sets() {
        let mut generator = serde_json::json!({
            "type": "minecraft:flat",
            "settings": {
                "biome": "example:lowlands",
                "layers": [{"height": 1, "block": "minecraft:stone"}]
            }
        });

        validate_flat_generator(&generator).unwrap();
        assert!(generator["settings"].get("structure_overrides").is_none());
        for value in [
            serde_json::json!([]),
            serde_json::json!(["example:ruins"]),
            serde_json::json!("example:ruins"),
        ] {
            generator["settings"]["structure_overrides"] = value;
            validate_flat_generator(&generator).unwrap();
        }
        for value in [
            serde_json::json!(null),
            serde_json::json!(["bad id"]),
            serde_json::json!([1]),
        ] {
            generator["settings"]["structure_overrides"] = value;
            assert!(validate_flat_generator(&generator).is_err());
        }
    }

    #[test]
    fn reads_damage_types_and_their_vanilla_tag_additions() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("renamed.jar");
        let write = |entries: &[(&str, &str)]| {
            let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
            let options = zip::write::SimpleFileOptions::default();
            for (path, json) in entries {
                jar.start_file(*path, options).unwrap();
                jar.write_all(json.as_bytes()).unwrap();
            }
            jar.finish().unwrap();
        };
        let metadata = (
            "fabric.mod.json",
            r#"{"schemaVersion":1,"id":"damage_example","version":"1"}"#,
        );
        let sanity = r#"{"message_id":"backrooms.sanity","exhaustion":0,"scaling":"never",
            "effects":"poking","death_message_type":"default"}"#;
        write(&[
            metadata,
            ("data/backrooms/damage_type/sanity.json", sanity),
            (
                "data/minecraft/tags/damage_type/no_knockback.json",
                r#"{"values":["backrooms:sanity"]}"#,
            ),
        ]);
        let content = fabric_worldgen(&path).unwrap().unwrap();
        assert_eq!(
            content.damage_types["backrooms:sanity"].message_id,
            "backrooms.sanity"
        );
        assert_eq!(content.damage_type_tags[0].name, "minecraft:no_knockback");
        assert_eq!(
            content.damage_type_tags[0].values[0].parts(),
            ("backrooms:sanity", true)
        );

        write(&[metadata, ("data/minecraft/damage_type/fall.json", sanity)]);
        let error = fabric_worldgen(&path).err().unwrap().to_string();
        assert!(error.contains("namespace propio"), "{error}");
    }

    #[test]
    fn recognizes_timeline_registry_resources() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("renamed.jar");
        let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (path, json) in [
            (
                "fabric.mod.json",
                r#"{"schemaVersion":1,"id":"time_example","version":"1"}"#,
            ),
            ("data/example/world_clock/clock.json", "{}"),
            (
                "data/example/timeline/day.json",
                r#"{"clock":"example:clock","period_ticks":20000}"#,
            ),
            (
                "data/example/tags/timeline/in_dimension.json",
                r##"{"values":["#minecraft:universal","example:day"]}"##,
            ),
        ] {
            jar.start_file(path, options).unwrap();
            jar.write_all(json.as_bytes()).unwrap();
        }
        jar.finish().unwrap();
        let content = fabric_worldgen(&path).unwrap().unwrap();
        assert_eq!(content.world_clocks["example:clock"], serde_json::json!({}));
        assert_eq!(content.timelines["example:day"]["period_ticks"], 20000);
        assert_eq!(content.timeline_tags[0].name, "example:in_dimension");
        assert_eq!(
            content.timeline_tags[0].values[0].parts(),
            ("#minecraft:universal", true)
        );
    }

    #[test]
    fn recognizes_an_archive_with_only_a_crafting_recipe() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("renamed.jar");
        let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        jar.start_file("fabric.mod.json", options).unwrap();
        jar.write_all(br#"{"schemaVersion":1,"id":"recipe_example","version":"1"}"#)
            .unwrap();
        jar.start_file("data/example/recipe/equipment/boots.json", options)
            .unwrap();
        jar.write_all(
            br#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:feather","minecraft:netherite_boots"],"result":{"id":"minecraft:netherite_boots","components":{"minecraft:item_name":"Hover Boots"}}}"#,
        )
        .unwrap();
        jar.finish().unwrap();

        let worldgen = fabric_worldgen(&path).unwrap().unwrap();
        assert_eq!(worldgen.recipes.len(), 1);
        assert_eq!(
            worldgen.recipes["example:equipment/boots"]["result"]["components"]["minecraft:item_name"],
            "Hover Boots"
        );
    }

    #[test]
    fn recognizes_vanilla_crafting_recipe_replacements() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("renamed.jar");
        let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        jar.start_file("fabric.mod.json", options).unwrap();
        jar.write_all(br#"{"schemaVersion":1,"id":"recipe_example","version":"1"}"#)
            .unwrap();
        jar.start_file("data/minecraft/recipe/bread.json", options)
            .unwrap();
        jar.write_all(
            br#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:wheat"],"result":{"id":"minecraft:bread","count":2}}"#,
        )
        .unwrap();
        jar.finish().unwrap();

        let worldgen = fabric_worldgen(&path).unwrap().unwrap();
        assert_eq!(worldgen.recipes.len(), 1);
        assert_eq!(
            worldgen.recipes["minecraft:bread"]["result"]["id"],
            "minecraft:bread"
        );
    }

    #[test]
    fn discovers_named_predicates_in_a_fabric_jar() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("mod.jar");
        let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        jar.start_file("fabric.mod.json", options).unwrap();
        jar.write_all(br#"{"schemaVersion":1,"id":"example","version":"1"}"#)
            .unwrap();
        jar.start_file("data/example/predicate/location/high.json", options)
            .unwrap();
        jar.write_all(
            br#"{"type":"minecraft:location_check","predicate":{"position":{"y":{"min":100}}}}"#,
        )
        .unwrap();
        jar.finish().unwrap();
        let pack = fabric_worldgen(&path).unwrap().unwrap();
        assert!(pack.predicates.contains_key("example:location/high"));
    }

    #[test]
    fn discovers_item_modifiers_in_a_fabric_jar() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("mod.jar");
        let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        jar.start_file("fabric.mod.json", options).unwrap();
        jar.write_all(br#"{"schemaVersion":1,"id":"example","version":"1"}"#)
            .unwrap();
        jar.start_file("data/example/item_modifier/tools/reset.json", options)
            .unwrap();
        jar.write_all(
            br#"{"type":"minecraft:set_components","components":{"minecraft:repair_cost":0}}"#,
        )
        .unwrap();
        jar.finish().unwrap();

        let pack = fabric_worldgen(&path).unwrap().unwrap();
        assert_eq!(
            pack.item_modifiers["example:tools/reset"]["components"]["minecraft:repair_cost"],
            0
        );

        // A function list the loot parser reads is accepted; an unknown function is not.
        for (modifier, accepted) in [
            (
                serde_json::json!({"type": "minecraft:sequence", "functions": [
                    {"type": "minecraft:set_attributes", "modifiers": [{"attribute": "minecraft:armor",
                        "id": "example:a", "amount": 1, "operation": "add_value", "slot": "head"}]},
                    {"type": "minecraft:filtered", "item_filter": {"items": "minecraft:stick"},
                        "on_pass": {"type": "minecraft:set_count", "count": 3}}]}),
                true,
            ),
            (
                serde_json::json!({"type": "minecraft:no_such_function"}),
                false,
            ),
        ] {
            let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
            jar.start_file("fabric.mod.json", options).unwrap();
            jar.write_all(br#"{"schemaVersion":1,"id":"example","version":"1"}"#)
                .unwrap();
            jar.start_file("data/example/item_modifier/tools/chain.json", options)
                .unwrap();
            serde_json::to_writer(&mut jar, &modifier).unwrap();
            jar.finish().unwrap();
            assert_eq!(fabric_worldgen(&path).is_ok(), accepted, "{modifier}");
        }
    }

    #[test]
    fn discovers_trial_spawners_slot_sources_and_named_tags() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("data.jar");
        let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (name, value) in [
            (
                "fabric.mod.json",
                serde_json::json!({"schemaVersion":1,"id":"example","version":"1"}),
            ),
            (
                "data/example/trial_spawner/crypt/normal.json",
                serde_json::json!({"total_mobs": 5}),
            ),
            (
                "data/example/slot_source/hands.json",
                serde_json::json!({"type": "minecraft:slot_range", "slots": "weapon.*"}),
            ),
            (
                "data/example/tags/instrument/horns.json",
                serde_json::json!({"values": ["minecraft:seek_goat_horn"]}),
            ),
            (
                "data/example/tags/loot_table/charts.json",
                serde_json::json!({"values": [{"id": "example:charts/a", "required": false}]}),
            ),
        ] {
            jar.start_file(name, options).unwrap();
            serde_json::to_writer(&mut jar, &value).unwrap();
        }
        jar.finish().unwrap();
        let pack = fabric_worldgen(&path).unwrap().unwrap();
        assert_eq!(pack.trial_spawners["example:crypt/normal"]["total_mobs"], 5);
        assert!(pack.slot_sources.contains_key("example:hands"));
        assert_eq!(
            pack.named_tags["minecraft:instrument"]["example:horns"],
            ["minecraft:seek_goat_horn"]
        );
        assert_eq!(
            pack.named_tags["minecraft:loot_table"]["example:charts"],
            ["example:charts/a"]
        );
    }

    #[test]
    fn discovers_villager_trades_and_their_tag_additions() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("trades.jar");
        let tag = "data/minecraft/tags/villager_trade/cartographer/level_2.json";
        let write = |tag_value| {
            let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
            let options = zip::write::SimpleFileOptions::default();
            for (name, value) in [
                (
                    "fabric.mod.json",
                    serde_json::json!({"schemaVersion":1,"id":"example","version":"1"}),
                ),
                (
                    "data/example/villager_trade/cartographer/2/chart.json",
                    serde_json::json!({
                        "wants": {"id": "minecraft:emerald", "count": {"type": "minecraft:uniform", "min": 2, "max": 4}},
                        "gives": {"id": "minecraft:map"}
                    }),
                ),
                (tag, tag_value),
            ] {
                jar.start_file(name, options).unwrap();
                serde_json::to_writer(&mut jar, &value).unwrap();
            }
            jar.finish().unwrap();
        };
        write(serde_json::json!({"replace": false, "values": ["example:cartographer/2/chart"]}));
        let pack = fabric_worldgen(&path).unwrap().unwrap();
        assert!(
            pack.villager_trades
                .contains_key("example:cartographer/2/chart")
        );
        assert_eq!(
            pack.villager_trade_tags["minecraft:cartographer/level_2"],
            ["example:cartographer/2/chart"]
        );
        // Replacing a vanilla trade tag would drop the vanilla trades.
        write(serde_json::json!({"replace": true, "values": []}));
        assert!(fabric_worldgen(&path).is_err());
    }

    #[test]
    fn discovers_loot_tables_by_resource_id_and_checks_the_context() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("loot.jar");
        let chest = "data/example/loot_table/chests/room/treasure.json";
        let write = |chest_table| {
            let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
            let options = zip::write::SimpleFileOptions::default();
            for (name, value) in [
                (
                    "fabric.mod.json",
                    serde_json::json!({"schemaVersion":1,"id":"example","version":"1"}),
                ),
                (
                    "data/example/loot_table/blocks/untouched.json",
                    serde_json::json!({"type":"minecraft:block","pools":[]}),
                ),
                (
                    "data/example/loot_table/uncategorized.json",
                    serde_json::json!({"pools":[]}),
                ),
                (chest, chest_table),
            ] {
                jar.start_file(name, options).unwrap();
                serde_json::to_writer(&mut jar, &value).unwrap();
            }
            jar.finish().unwrap();
        };
        write(serde_json::json!({"type":"minecraft:chest","pools":[]}));
        let pack = fabric_worldgen(&path).unwrap().unwrap();
        assert_eq!(pack.loot_tables.len(), 3);
        assert!(pack.loot_tables.contains_key("example:uncategorized"));
        assert_eq!(
            pack.loot_tables["example:chests/room/treasure"]["type"],
            "minecraft:chest"
        );
        assert_eq!(
            pack.loot_tables["example:blocks/untouched"]["type"],
            "minecraft:block"
        );
        write(serde_json::json!({"pools":[]}));
        let pack = fabric_worldgen(&path).unwrap().unwrap();
        assert!(
            pack.loot_tables["example:chests/room/treasure"]
                .get("type")
                .is_none()
        );
        write(serde_json::json!({"type":"minecraft:entity","pools":[]}));
        assert_eq!(
            fabric_worldgen(&path).unwrap().unwrap().loot_tables["example:chests/room/treasure"]["type"],
            "minecraft:entity"
        );
        write(serde_json::json!({"type":"minecraft:vault","pools":[]}));
        assert_eq!(
            fabric_worldgen(&path).unwrap().unwrap().loot_tables["example:chests/room/treasure"]["type"],
            "minecraft:vault"
        );
        for context in ["archaeology", "equipment", "generic"] {
            write(serde_json::json!({"type":format!("minecraft:{context}"),"pools":[]}));
            fabric_worldgen(&path).unwrap().unwrap();
        }
        // Tables above the generic 16 KiB JSON bound still load, up to 128 KiB.
        let padding = "x".repeat(40 * 1024);
        write(serde_json::json!({"type":"minecraft:chest","pools":[],"random_sequence":padding}));
        fabric_worldgen(&path).unwrap().unwrap();
        for invalid_type in [serde_json::json!("minecraft:unknown_context"), Value::Null] {
            write(serde_json::json!({"type":invalid_type,"pools":[]}));
            let error = fabric_worldgen(&path).err().unwrap().to_string();
            assert!(
                error.contains(chest) && error.contains("tipo de tabla de botín"),
                "{error}"
            );
        }
    }

    #[test]
    fn bounds_decompressed_functions_material_rules_and_advancements_independently() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("functions.jar");
        let function = "data/example/function/large.mcfunction";
        let metadata = r#"{"schemaVersion":1,"id":"example","version":"1"}"#;
        let last_command = "scoreboard players add result sample 1\n";
        let limit = 128 * 1024;
        let write = |resource: &str, size: usize, json: &[u8]| {
            let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            jar.start_file("fabric.mod.json", options).unwrap();
            jar.write_all(metadata.as_bytes()).unwrap();
            jar.start_file(function, options).unwrap();
            if resource == function {
                let padding = " ".repeat(size - last_command.len() - 2);
                write!(jar, "#{padding}\n{last_command}").unwrap();
            } else {
                jar.write_all(last_command.as_bytes()).unwrap();
                jar.start_file(resource, options).unwrap();
                jar.write_all(json).unwrap();
                jar.write_all(&vec![b' '; size - json.len()]).unwrap();
            }
            jar.finish().unwrap();
        };
        write(function, limit, b"");
        let pack = fabric_worldgen(&path).unwrap().unwrap();
        assert_eq!(
            pack.functions.bodies["example:large"],
            [last_command.trim_end()]
        );
        write(function, limit + 1, b"");
        let error = fabric_worldgen(&path).err().unwrap().to_string();
        assert!(
            error.contains(function) && error.contains("131072 bytes"),
            "{error}"
        );

        let material = "data/example/worldgen/material_rule/surface.json";
        write(material, 64 * 1024, b"{}");
        let pack = fabric_worldgen(&path).unwrap().unwrap();
        assert!(pack.noise.materials.rules["example:surface"].is_object());
        write(material, 64 * 1024 + 1, b"{}");
        let error = fabric_worldgen(&path).err().unwrap().to_string();
        assert!(
            error.contains(material) && error.contains("65536 bytes"),
            "{error}"
        );

        let json = "data/example/tags/function/load.json";
        write(json, 16 * 1024 + 1, b"{}");
        let error = fabric_worldgen(&path).err().unwrap().to_string();
        assert!(
            error.contains(json) && error.contains("16384 bytes"),
            "{error}"
        );

        let advancement = "data/example/advancement/challenge.json";
        let json = br#"{"criteria":{"active":{"trigger":"minecraft:tick"}}}"#;
        write(advancement, 128 * 1024, json);
        let pack = fabric_worldgen(&path).unwrap().unwrap();
        assert!(pack.advancements.contains_key("example:challenge"));
        write(advancement, 128 * 1024 + 1, json);
        let error = fabric_worldgen(&path).err().unwrap().to_string();
        assert!(
            error.contains(advancement) && error.contains("131072 bytes"),
            "{error}"
        );
    }

    #[test]
    fn reads_vanilla_placement_codec_ids_without_a_namespace() {
        let mut placed: PlacedDefinition = serde_json::from_str(
            r#"{"feature":"minecraft:basalt_blobs","placement":[
                {"type":"count","count":170},
                {"type":"minecraft:in_square"},
                {"type":"height_range","height":{"type":"uniform",
                    "max_inclusive":{"below_top":0},"min_inclusive":{"above_bottom":0}}},
                {"type":"minecraft:block_predicate_filter","predicate":{
                    "type":"minecraft:matching_blocks","offset":[0,0,0],"blocks":["minecraft:netherrack"]}},
                {"type":"biome"}]}"#,
        )
        .unwrap();
        validate_placement(&mut placed.placement).unwrap();
        assert!(matches!(
            placed.placement[0],
            Placement::Count {
                count: IntProvider::Constant(170)
            }
        ));
        assert!(matches!(
            placed.placement[2],
            Placement::HeightRange {
                height: HeightRange::Uniform { .. }
            }
        ));
    }

    #[test]
    fn accepts_absolute_height_in_a_placement_modifier() {
        let mut placement: Vec<Placement> =
            serde_json::from_str(r#"[{"type":"minecraft:height_range","height":{"absolute":16}}]"#)
                .unwrap();
        validate_placement(&mut placement).unwrap();
    }

    #[test]
    fn reads_the_java_integer_range_for_surface_water_depth() {
        for (kind, depth) in [
            ("minecraft:surface_water_depth_filter", 0),
            ("surface_water_depth_filter", i32::MIN),
            ("surface_water_depth_filter", i32::MAX),
        ] {
            let modifier = serde_json::from_value(serde_json::json!({
                "type": kind, "max_water_depth": depth
            }))
            .unwrap();
            let mut placement = [modifier];
            validate_placement(&mut placement).unwrap();
            assert!(matches!(
                placement[0],
                Placement::SurfaceWaterDepthFilter { max_water_depth } if max_water_depth == depth
            ));
        }
    }

    #[test]
    fn reads_noise_settings_with_explicit_block_properties_above_the_metadata_limit() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("terrain.jar");
        let entry = "data/minecraft/worldgen/noise_settings/nether.json";
        let settings = serde_json::json!({
            "sea_level": 32, "default_block": {"id":"minecraft:netherrack"},
            "default_fluid": {"id":"minecraft:lava","properties":{"level":"0"}},
            "noise": {"min_y":0,"height":128}, "material_rule":"minecraft:nether",
            "noise_router": {
                "final_density":0, "chunk_surface_level":0, "temperature":0, "vegetation":0,
                "continents":0, "erosion":0, "depth":0, "ridges":0
            },
            "spawn_target":[]
        });
        let write = |length| {
            let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
            let options = zip::write::SimpleFileOptions::default();
            jar.start_file("fabric.mod.json", options).unwrap();
            jar.write_all(br#"{"schemaVersion":1,"id":"terrain","version":"1"}"#)
                .unwrap();
            jar.start_file(entry, options).unwrap();
            let mut bytes = serde_json::to_vec(&settings).unwrap();
            bytes.resize(length, b' ');
            jar.write_all(&bytes).unwrap();
            jar.finish().unwrap();
        };
        write(36_787);
        let pack = fabric_worldgen(&path).unwrap().unwrap();
        let settings_read = &pack.noise.settings["minecraft:nether"];
        let serialized = serde_json::to_value(settings_read).unwrap();
        assert_eq!(serialized["default_block"], settings["default_block"]);
        assert_eq!(serialized["default_fluid"], settings["default_fluid"]);
        write(64 * 1024 + 1);
        let error = fabric_worldgen(&path).err().unwrap().to_string();
        assert!(
            error.contains(entry) && error.contains("65536 bytes"),
            "{error}"
        );
    }

    #[test]
    fn reads_vanilla_feature_replacements_and_new_minecraft_feature_ids() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("features.jar");
        let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
        for (name, value) in [
            (
                "fabric.mod.json",
                r#"{"schemaVersion":1,"id":"terrain","version":"1"}"#,
            ),
            (
                "data/minecraft/worldgen/feature/ore_quartz.json",
                r#"{"type":"minecraft:no_op"}"#,
            ),
            (
                "data/minecraft/worldgen/feature/new_quartz.json",
                r#"{"type":"minecraft:no_op"}"#,
            ),
            (
                "data/minecraft/worldgen/placed_feature/ore_quartz_nether.json",
                r#"{"feature":"minecraft:new_quartz","placement":[]}"#,
            ),
        ] {
            jar.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            jar.write_all(value.as_bytes()).unwrap();
        }
        jar.finish().unwrap();
        let pack = fabric_worldgen(&path).unwrap().unwrap();
        assert_eq!(
            pack.configured_features
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["minecraft:new_quartz", "minecraft:ore_quartz"]
        );
        assert_eq!(pack.placed_features[0].name, "minecraft:ore_quartz_nether");
    }

    #[test]
    fn reads_jigsaw_structures_with_inline_and_uniform_heights() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("structures.jar");
        let entry = "data/example/worldgen/structure/ship.json";
        let write = |value: &Value| {
            let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
            let options = zip::write::SimpleFileOptions::default();
            jar.start_file("fabric.mod.json", options).unwrap();
            jar.write_all(br#"{"schemaVersion":1,"id":"example","version":"1"}"#)
                .unwrap();
            jar.start_file(entry, options).unwrap();
            serde_json::to_writer(&mut jar, value).unwrap();
            jar.finish().unwrap();
        };
        let mut definition = serde_json::json!({
            "type":"minecraft:jigsaw","biomes":"#example:has_ship","step":"surface_structures",
            "spawn_overrides":{},"start_pool":"example:ship","size":3,"start_height":{"absolute":-9},
            "dimension_padding":20,"max_distance_from_center":1,"project_start_to_heightmap":"WORLD_SURFACE_WG",
            "use_expansion_hack":false
        });
        write(&definition);
        assert!(fabric_worldgen(&path).unwrap().is_some());
        definition["start_height"] = serde_json::json!({"type":"minecraft:uniform",
            "min_inclusive":{"absolute":20},"max_inclusive":{"absolute":240}});
        for setting in ["apply_waterlogging", "ignore_waterlogging"] {
            definition["liquid_settings"] = Value::String(setting.into());
            write(&definition);
            assert!(fabric_worldgen(&path).unwrap().is_some());
        }
        definition["liquid_settings"] = Value::String("unknown".into());
        write(&definition);
        let error = fabric_worldgen(&path).err().unwrap().to_string();
        assert!(
            error.contains(entry) && error.contains("unknown"),
            "{error}"
        );
        definition
            .as_object_mut()
            .unwrap()
            .remove("liquid_settings");
        definition["size"] = serde_json::json!(21);
        write(&definition);
        let error = fabric_worldgen(&path).err().unwrap().to_string();
        assert!(error.contains(entry) && error.contains("size"), "{error}");
    }

    #[test]
    fn admits_vanilla_count_limit_and_still_checks_combined_candidates() {
        let check = |placement| -> Result<()> {
            let mut placed: PlacedDefinition = serde_json::from_value(serde_json::json!({
                "feature": "minecraft:no_op", "placement": placement
            }))?;
            placed.validate()
        };
        let count = |count| serde_json::json!({"type":"minecraft:count", "count":count});
        check([count(4096), count(64)]).unwrap();
        assert!(
            check([count(4097), count(1)])
                .unwrap_err()
                .to_string()
                .contains("count")
        );
        assert!(
            check([count(4096), count(65)])
                .unwrap_err()
                .to_string()
                .contains("candidatos")
        );
    }

    #[test]
    fn validates_long_placement_chains_without_increasing_the_candidate_budget() {
        let chain = |length| -> Result<()> {
            let mut placed: PlacedDefinition = serde_json::from_value(serde_json::json!({
                "feature": "minecraft:ore_quartz",
                "placement": vec![serde_json::json!({"type":"minecraft:in_square"}); length],
            }))?;
            placed.validate()
        };
        chain(18).unwrap();
        assert!(
            chain(25)
                .unwrap_err()
                .to_string()
                .contains("24 modificadores")
        );
    }

    #[test]
    fn admits_expansion_after_rarity_with_a_hard_candidate_limit() {
        let count = |count| Placement::Count {
            count: IntProvider::Constant(count),
        };
        let rarity = || Placement::RarityFilter { chance: 1000 };
        validate_placement(&mut [count(4096), rarity(), count(512)]).unwrap();
        for mut placement in [
            [count(4096), count(65), rarity()],
            [count(4096), rarity(), count(513)],
            [
                count(4096),
                Placement::RarityFilter { chance: 1 },
                count(65),
            ],
        ] {
            assert!(
                validate_placement(&mut placement)
                    .unwrap_err()
                    .to_string()
                    .contains("candidatos")
            );
        }
    }

    #[test]
    fn reads_biased_height_anchors_and_rejects_invalid_inner() {
        let read = |inner: Option<i64>| -> Result<()> {
            let mut height = serde_json::json!({
                "type":"minecraft:biased_to_bottom",
                "min_inclusive":{"above_bottom":16},
                "max_inclusive":{"below_top":64}
            });
            if let Some(inner) = inner {
                height["inner"] = inner.into();
            }
            let mut placed: PlacedDefinition = serde_json::from_value(serde_json::json!({
                "feature":"minecraft:no_op","placement":[{"type":"minecraft:height_range","height":height}]
            }))?;
            placed.validate()?;
            Ok(())
        };
        read(None).unwrap();
        read(Some(5)).unwrap();
        for inner in [0, -1, i64::from(i32::MAX) + 1] {
            assert!(read(Some(inner)).is_err(), "inner={inner}");
        }
    }

    #[test]
    fn admits_large_feature_documents_and_resolves_their_nested_references() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("placements.jar");
        let entry = "data/example/worldgen/placed_feature/crystal.json";
        let write = |size| {
            let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
            let options = zip::write::SimpleFileOptions::default();
            jar.start_file("fabric.mod.json", options).unwrap();
            jar.write_all(br#"{"schemaVersion":1,"id":"example","version":"1"}"#)
                .unwrap();
            jar.start_file(entry, options).unwrap();
            jar.write_all(&vec![b' '; size]).unwrap();
            jar.write_all(br#"{
                "feature":{"type":"minecraft:simple_random_selector","features":["example:base"]},
                "placement":[{"type":"minecraft:heightmap","heightmap":"WORLD_SURFACE_WG"},
                    {"type":"minecraft:block_predicate_filter","predicate":{"type":"minecraft:any_of",
                        "predicates":[{"type":"minecraft:matching_blocks","blocks":"minecraft:air"}]}}]
            }"#).unwrap();
            jar.finish().unwrap();
        };
        write(53_612);
        let data = fabric_worldgen(&path).unwrap().unwrap();
        let [placed] = data.placed_features.as_slice() else {
            panic!("expected one placement");
        };
        let mut references = Vec::new();
        placed
            .definition
            .visit_references(&mut |registry, id| references.push((registry, id.to_owned())));
        assert_eq!(references, [("placed_feature", "example:base".to_owned())]);
        write(65_536);
        let error = fabric_worldgen(&path).err().unwrap().to_string();
        assert!(error.contains(entry) && error.contains("65536"), "{error}");
    }
}

#[derive(Default)]
pub struct FabricWorldgen {
    pub commands: Vec<FabricCommand>,
    /// Blocks, items and biome features the initializer registers.
    pub content: crate::aot::fabric_content::FabricContent,
    pub placed_features: Vec<FabricPlacedFeature>,
    pub configured_features: BTreeMap<String, FabricConfiguredFeature>,
    pub dimensions: Vec<DimensionDefinition>,
    /// Custom types with no dimension referring to them inside this JAR.
    pub standalone_dimension_types: BTreeMap<String, DimensionProperties>,
    pub dimension_heights: BTreeMap<String, VanillaDimensionHeight>,
    pub biome_tags: Vec<TagDefinition>,
    pub block_tags: Vec<TagDefinition>,
    pub item_tags: Vec<TagDefinition>,
    pub entity_type_tags: Vec<TagDefinition>,
    pub structure_tags: Vec<TagDefinition>,
    pub biomes: Vec<FabricBiome>,
    pub carvers: BTreeMap<String, FabricCarver>,
    pub loot_tables: BTreeMap<String, Value>,
    /// `villager_trade/` definitions, which the host offers like vanilla `VillagerTrade`.
    pub villager_trades: BTreeMap<String, Value>,
    /// Entries `tags/villager_trade/` files append to trade tags, in file order.
    pub villager_trade_tags: BTreeMap<String, Vec<String>>,
    pub item_modifiers: BTreeMap<String, Value>,
    /// `slot_source/` definitions, which the engine reads like datapack slot sources.
    pub slot_sources: BTreeMap<String, Value>,
    pub predicates: BTreeMap<String, Value>,
    pub recipes: BTreeMap<String, Value>,
    pub world_clocks: BTreeMap<String, Value>,
    pub timelines: BTreeMap<String, Value>,
    pub timeline_tags: Vec<TagDefinition>,
    pub damage_types: BTreeMap<String, FabricDamageType>,
    pub damage_type_tags: Vec<TagDefinition>,
    pub enchantments: BTreeMap<String, FabricEnchantment>,
    pub enchantment_tags: Vec<TagDefinition>,
    pub dialogs: BTreeMap<String, FabricDialog>,
    pub trim_patterns: BTreeMap<String, Value>,
    /// `trial_spawner/` configurations, a dynamic registry the engine loads like a datapack's.
    pub trial_spawners: BTreeMap<String, Value>,
    /// Tags of name-keyed registries (`minecraft:instrument`, `minecraft:loot_table`) by
    /// registry and tag, with entries in file order.
    pub named_tags: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    /// WorldPortal configs from `worldportal/portal/`, keyed `<namespace>:<path>` like the mod.
    pub world_portals: BTreeMap<String, Value>,
    /// DimensionFixer data from `dimensionfixer/alias/` and `dimensionfixer/tweak/`.
    pub dimension_aliases: BTreeMap<String, Value>,
    pub dimension_tweaks: BTreeMap<String, Value>,
    /// Filament block definitions by resource path, the order Filament registers them in.
    pub filament_blocks: BTreeMap<String, FilamentBlock>,
    pub filament_entities: BTreeMap<String, FilamentEntity>,
    pub filament_items: BTreeMap<String, FilamentItem>,
    pub filament_models: BTreeMap<String, FilamentModel>,
    pub functions: FunctionPack,
    pub structure_sets: Vec<FabricStructureSet>,
    pub structures: BTreeMap<String, FabricStructure>,
    pub structure_templates: BTreeMap<String, Vec<u8>>,
    pub processor_lists: BTreeMap<String, FabricProcessorList>,
    pub template_pools: BTreeMap<String, FabricTemplatePool>,
    pub advancements: BTreeMap<String, FabricAdvancement>,
    pub noise: NoiseRegistry,
}

/// A vanilla dimension type with a different vertical range and the same environment.
pub struct VanillaDimensionHeight {
    /// A new bottom of the world; [`None`] keeps the vanilla one.
    pub min_y: Option<i32>,
    pub height: i32,
    pub logical_height: i32,
    pub environment: Value,
}

impl VanillaDimensionHeight {
    fn parse(mut definition: Value) -> Result<Self> {
        let object = definition
            .as_object_mut()
            .ok_or("tipo de dimensión inválido")?;
        let has_min_y = object.contains_key("min_y");
        let mut integer = |name: &str| {
            object
                .remove(name)
                .and_then(|value| value.as_i64())
                .and_then(|value| i32::try_from(value).ok())
                .ok_or_else(|| format!("{name}: se requiere un entero"))
        };

        let min_y = if has_min_y {
            Some(integer("min_y")?)
        } else {
            None
        };
        let height = integer("height")?;
        let logical_height = integer("logical_height")?;
        // Vanilla `DimensionType` limits: 16 to 4064 blocks in steps of 16, between -2032 and 2032.
        if !(16..=4064).contains(&height) || height % 16 != 0 {
            return Err("height: se requiere un múltiplo de 16 entre 16 y 4064".into());
        }
        if let Some(min_y) = min_y
            && (min_y % 16 != 0 || min_y < -2032 || min_y + height > 2032)
        {
            return Err("min_y: fuera de los límites de vanilla".into());
        }
        if !(0..=height).contains(&logical_height) {
            return Err("logical_height: fuera de la altura de la dimensión".into());
        }
        Ok(Self {
            min_y,
            height,
            logical_height,
            environment: definition,
        })
    }
}

pub struct FabricPlacedFeature {
    pub name: String,
    pub definition: PlacedDefinition,
    pub fingerprint: String,
}

#[derive(Clone, Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum Placement {
    #[serde(rename = "minecraft:count", alias = "count")]
    Count { count: IntProvider },
    /// One of Repurposed Structures' placement modifiers, which the feature reader wraps.
    #[serde(rename = "repurposed_structures:placement")]
    Repurposed {
        rs: super::repurposed_features::RepurposedPlacement,
    },
    #[serde(
        rename = "minecraft:count_on_every_layer",
        alias = "count_on_every_layer"
    )]
    CountOnEveryLayer { count: u16 },
    #[serde(rename = "minecraft:noise_based_count", alias = "noise_based_count")]
    NoiseBasedCount {
        noise_to_count_ratio: i32,
        noise_factor: f64,
        #[serde(default)]
        noise_offset: f64,
    },
    #[serde(
        rename = "minecraft:noise_threshold_count",
        alias = "noise_threshold_count"
    )]
    NoiseThresholdCount {
        noise_level: f64,
        below_noise: i32,
        above_noise: i32,
    },
    #[serde(rename = "minecraft:in_square", alias = "in_square")]
    InSquare {},
    #[serde(rename = "minecraft:biome", alias = "biome")]
    Biome {},
    #[serde(rename = "minecraft:rarity_filter", alias = "rarity_filter")]
    RarityFilter { chance: u32 },
    #[serde(rename = "minecraft:random_chance", alias = "random_chance")]
    RandomChance { chance: f32 },
    #[serde(rename = "minecraft:randomly_selected", alias = "randomly_selected")]
    RandomlySelected { placements: Vec<Placement> },
    #[serde(rename = "minecraft:height_range", alias = "height_range")]
    HeightRange { height: HeightRange },
    #[serde(rename = "minecraft:heightmap", alias = "heightmap")]
    Heightmap { heightmap: HeightMap },
    #[serde(
        rename = "minecraft:surface_water_depth_filter",
        alias = "surface_water_depth_filter"
    )]
    SurfaceWaterDepthFilter { max_water_depth: i32 },
    #[serde(
        rename = "minecraft:block_predicate_filter",
        alias = "block_predicate_filter"
    )]
    BlockPredicateFilter { predicate: FeaturePredicate },
    #[serde(rename = "minecraft:environment_scan", alias = "environment_scan")]
    EnvironmentScan {
        direction_of_search: ScanDirection,
        max_steps: u8,
        target_condition: FeaturePredicate,
        allowed_search_condition: Option<FeaturePredicate>,
    },
    #[serde(rename = "minecraft:offset", alias = "offset")]
    Offset {
        #[serde(deserialize_with = "deserialize_int_provider")]
        x: IntProvider,
        #[serde(deserialize_with = "deserialize_int_provider")]
        y: IntProvider,
        #[serde(deserialize_with = "deserialize_int_provider")]
        z: IntProvider,
    },
    #[serde(rename = "minecraft:random_offset", alias = "random_offset")]
    RandomOffset {
        #[serde(deserialize_with = "deserialize_int_provider")]
        xz_spread: IntProvider,
        #[serde(deserialize_with = "deserialize_int_provider")]
        y_spread: IntProvider,
    },
    #[serde(rename = "pumpkin:code_placement")]
    Code {
        placement: String,
        #[serde(default)]
        config: Value,
    },
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScanDirection {
    Down,
    Up,
}

#[derive(Clone, Deserialize)]
#[serde(remote = "Self", tag = "type", deny_unknown_fields)]
pub enum HeightRange {
    #[serde(rename = "minecraft:constant", alias = "constant")]
    Constant { value: VerticalAnchor },
    #[serde(rename = "minecraft:uniform", alias = "uniform")]
    Uniform {
        min_inclusive: VerticalAnchor,
        max_inclusive: VerticalAnchor,
    },
    #[serde(rename = "minecraft:trapezoid", alias = "trapezoid")]
    Trapezoid {
        min_inclusive: VerticalAnchor,
        max_inclusive: VerticalAnchor,
        plateau: Option<u16>,
    },
    #[serde(rename = "minecraft:biased_to_bottom", alias = "biased_to_bottom")]
    BiasedToBottom {
        min_inclusive: VerticalAnchor,
        max_inclusive: VerticalAnchor,
        inner: Option<NonZeroU32>,
    },
    #[serde(
        rename = "minecraft:very_biased_to_bottom",
        alias = "very_biased_to_bottom"
    )]
    VeryBiasedToBottom {
        min_inclusive: VerticalAnchor,
        max_inclusive: VerticalAnchor,
        inner: Option<NonZeroU32>,
    },
}

impl<'de> Deserialize<'de> for HeightRange {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        if value.get("type").is_some() {
            Self::deserialize(value).map_err(serde::de::Error::custom)
        } else {
            VerticalAnchor::deserialize(value)
                .map(|value| Self::Constant { value })
                .map_err(serde::de::Error::custom)
        }
    }
}

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum VerticalAnchor {
    Absolute { absolute: i16 },
    AboveBottom { above_bottom: i16 },
    BelowTop { below_top: i16 },
    RelativeToSeaLevel { relative_to_sea_level: i16 },
}

impl VerticalAnchor {
    pub(super) fn validate(&self) -> Result<()> {
        let offset = match *self {
            Self::Absolute { absolute } => absolute,
            Self::RelativeToSeaLevel {
                relative_to_sea_level,
            } => relative_to_sea_level,
            Self::AboveBottom { above_bottom } => above_bottom,
            Self::BelowTop { below_top } => below_top,
        };
        if !(-2032..=2031).contains(&offset) {
            return Err("ancla de altura fuera del rango de Minecraft".into());
        }
        Ok(())
    }
}

impl From<VerticalAnchor> for YOffset {
    fn from(anchor: VerticalAnchor) -> Self {
        match anchor {
            VerticalAnchor::Absolute { absolute } => Self::Absolute(Absolute { absolute }),
            VerticalAnchor::AboveBottom { above_bottom } => {
                Self::AboveBottom(AboveBottom { above_bottom })
            }
            VerticalAnchor::BelowTop { below_top } => Self::BelowTop(BelowTop { below_top }),
            VerticalAnchor::RelativeToSeaLevel {
                relative_to_sea_level,
            } => Self::RelativeToSeaLevel(RelativeToSeaLevel {
                relative_to_sea_level,
            }),
        }
    }
}

pub(super) fn validate_placement(placement: &mut [Placement]) -> Result<()> {
    const MAX_CANDIDATES: u32 = 262_144;
    const MAX_RARITY_MULTIPLIER: u64 = 8;
    if placement.len() > 24 {
        return Err("placement admite hasta 24 modificadores".into());
    }
    let mut candidates = 1u64;
    let mut rarity_multiplier = 1;
    for modifier in placement {
        match modifier {
            Placement::Count { count } => {
                bounds(count, "count", 0, 4096)?;
                candidates *= count.get_max() as u64;
            }
            Placement::Repurposed { rs } => {
                rs.validate()?;
                // `unlimited_count` has no codec bound; the placement bound still applies.
                if let super::repurposed_features::RepurposedPlacement::UnlimitedCount { count } = rs {
                    candidates *= count.get_max().max(0) as u64;
                }
            }
            Placement::CountOnEveryLayer { count } => {
                if *count > 256 {
                    return Err("count_on_every_layer supera 256 candidatos".into());
                }
                candidates *= u64::from(*count);
            }
            Placement::NoiseBasedCount {
                noise_to_count_ratio,
                noise_factor,
                noise_offset,
            } => {
                if !noise_factor.is_finite() || *noise_factor == 0.0 || !noise_offset.is_finite() {
                    return Err("noise_based_count requiere valores finitos y noise_factor distinto de cero".into());
                }
                let ratio = f64::from(*noise_to_count_ratio);
                // Conservative bound for the single-octave simplex sample.
                let max_count = ((*noise_offset * ratio) + 2.0 * ratio.abs()).ceil();
                if max_count > f64::from(MAX_CANDIDATES) {
                    return Err(format!(
                        "placement supera {MAX_CANDIDATES} candidatos por elemento"
                    )
                    .into());
                }
                candidates *= max_count as u64;
            }
            Placement::RandomChance { chance } => {
                if !(0.0..=1.0).contains(chance) {
                    return Err("random_chance requiere una probabilidad dentro de 0..=1".into());
                }
            }
            Placement::RandomlySelected { placements } => {
                if placements.is_empty() {
                    return Err("randomly_selected requiere al menos un modificador".into());
                }
                // shortcut: each option is bounded alone, not multiplied into the chain's candidates.
                for option in placements {
                    validate_placement(std::slice::from_mut(option))?;
                }
            }
            Placement::RarityFilter { chance } => {
                if !(1..=i32::MAX as u32).contains(chance) {
                    return Err("chance debe ser un entero positivo de Java".into());
                }
                // Keep a hard bound even if every random draw passes the filter.
                rarity_multiplier =
                    (rarity_multiplier * u64::from(*chance)).min(MAX_RARITY_MULTIPLIER);
            }
            Placement::HeightRange { height } => {
                if let HeightRange::BiasedToBottom {
                    inner: Some(inner), ..
                }
                | HeightRange::VeryBiasedToBottom {
                    inner: Some(inner), ..
                } = height
                    && inner.get() > i32::MAX as u32
                {
                    return Err("height_range: inner supera el entero positivo de Java".into());
                }
                let (min, max) = match height {
                    HeightRange::Constant { value } => (&*value, &*value),
                    HeightRange::Uniform {
                        min_inclusive,
                        max_inclusive,
                    }
                    | HeightRange::Trapezoid {
                        min_inclusive,
                        max_inclusive,
                        ..
                    }
                    | HeightRange::BiasedToBottom {
                        min_inclusive,
                        max_inclusive,
                        ..
                    }
                    | HeightRange::VeryBiasedToBottom {
                        min_inclusive,
                        max_inclusive,
                        ..
                    } => (&*min_inclusive, &*max_inclusive),
                };
                for (name, anchor) in [("min_inclusive", min), ("max_inclusive", max)] {
                    anchor
                        .validate()
                        .map_err(|error| format!("{name}: {error}"))?;
                }
            }
            Placement::BlockPredicateFilter { predicate } => predicate.validate()?,
            Placement::EnvironmentScan {
                max_steps,
                target_condition,
                allowed_search_condition,
                ..
            } => {
                if !(1..=32).contains(max_steps) {
                    return Err("environment_scan: max_steps fuera de 1..=32".into());
                }
                target_condition.validate()?;
                if let Some(allowed) = allowed_search_condition {
                    allowed.validate()?;
                }
            }
            Placement::Offset { x, y, z } => {
                for (axis, value) in [("x", x), ("y", y), ("z", z)] {
                    bounds(value, axis, -16, 16)?;
                }
            }
            Placement::RandomOffset {
                xz_spread,
                y_spread,
            } => {
                for (axis, value) in [("xz_spread", xz_spread), ("y_spread", y_spread)] {
                    bounds(value, axis, -16, 16)?;
                }
            }
            Placement::Code { placement, .. } => {
                if !valid_resource_id(placement) {
                    return Err(format!("placement de código inválido: {placement}").into());
                }
            }
            _ => {}
        }
        let limit = u64::from(MAX_CANDIDATES) * rarity_multiplier;
        if candidates > limit {
            return Err(format!("placement supera {limit} candidatos por elemento").into());
        }
    }
    Ok(())
}

fn dimension_entry(name: &str) -> Option<(&str, &str, &str)> {
    [
        ("dimension", "dimension/"),
        ("dimension_type", "dimension_type/"),
    ]
    .into_iter()
    .find_map(|(kind, prefix)| {
        let (namespace, key) = worldgen_resource_name(name, prefix)?;
        (!matches!(namespace, "." | "..")
            && (namespace != "minecraft"
                || matches!(
                    key,
                    "overworld" | "overworld_caves" | "the_nether" | "the_end"
                )))
        .then_some((namespace, kind, key))
    })
}

fn worldgen_entry(name: &str) -> bool {
    worldgen_resource_name(name, PLACED_FEATURE_PREFIX).is_some()
        || worldgen_resource_name(name, FEATURE_PREFIX).is_some()
        || dimension_entry(name).is_some()
        || biome_tag_name(name).is_some()
        || block_tag_name(name).is_some()
        || worldgen_resource_name(name, "tags/item/").is_some()
        || worldgen_resource_name(name, "tags/entity_type/").is_some()
        || worldgen_resource_name(name, "tags/worldgen/structure/").is_some()
        || resource_name(name, "function/", ".mcfunction").is_some()
        || worldgen_resource_name(name, "tags/function/").is_some()
        || worldgen_resource_name(name, "worldgen/structure_set/").is_some()
        || worldgen_resource_name(name, "worldgen/structure/").is_some()
        || worldgen_resource_name(name, "worldgen/processor_list/").is_some()
        || worldgen_resource_name(name, "worldgen/template_pool/").is_some()
        || resource_name(name, "structure/", ".nbt").is_some()
        || worldgen_resource_name(name, "advancement/").is_some()
        || worldgen_resource_name(name, LOOT_PREFIX).is_some()
        || worldgen_resource_name(name, "item_modifier/").is_some()
        || worldgen_resource_name(name, "villager_trade/").is_some()
        || worldgen_resource_name(name, "slot_source/").is_some()
        || worldgen_resource_name(name, "tags/villager_trade/").is_some()
        || worldgen_resource_name(name, "predicate/").is_some()
        || worldgen_resource_name(name, "recipe/").is_some()
        || worldgen_resource_name(name, "world_clock/").is_some()
        || worldgen_resource_name(name, "timeline/").is_some()
        || worldgen_resource_name(name, "tags/timeline/").is_some()
        || worldgen_resource_name(name, "damage_type/").is_some()
        || worldgen_resource_name(name, "tags/damage_type/").is_some()
        || worldgen_resource_name(name, "enchantment/").is_some()
        || worldgen_resource_name(name, "tags/enchantment/").is_some()
        || worldgen_resource_name(name, "dialog/").is_some()
        || worldgen_resource_name(name, "trim_pattern/").is_some()
        || worldgen_resource_name(name, "painting_variant/").is_some()
        || worldgen_resource_name(name, "trial_spawner/").is_some()
        || worldgen_resource_name(name, "tags/instrument/").is_some()
        || worldgen_resource_name(name, "tags/loot_table/").is_some()
        || worldgen_resource_name(name, "tags/memory_module_type/").is_some()
        || worldgen_resource_name(name, "tags/activity/").is_some()
        || worldgen_resource_name(name, "tags/painting_variant/").is_some()
        || worldgen_resource_name(name, "tags/point_of_interest_type/").is_some()
        || worldgen_resource_name(name, "filament/block/").is_some()
        || worldgen_resource_name(name, "filament/decoration/").is_some()
        || worldgen_resource_name(name, "filament/entity/").is_some()
        || worldgen_resource_name(name, "filament/item/").is_some()
        || filament_model_entry(name).is_some()
        || worldgen_resource_name(name, "worldgen/biome/").is_some()
        || worldgen_resource_name(name, "worldgen/carver/").is_some()
        || worldgen_resource_name(name, "worldgen/noise_settings/").is_some()
        || worldgen_resource_name(name, "worldgen/density_function/").is_some()
        || worldgen_resource_name(name, "worldgen/noise/").is_some()
        || worldgen_resource_name(name, "worldgen/material_rule/").is_some()
        || worldgen_resource_name(name, "worldgen/material_condition/").is_some()
}

fn filament_model_entry(name: &str) -> Option<(&str, &str, ModelFormat)> {
    [
        (".ajblueprint", ModelFormat::AnimatedJavaBlueprint),
        (".ajmodel", ModelFormat::AnimatedJavaModel),
        (".bbmodel", ModelFormat::Blockbench),
    ]
    .into_iter()
    .find_map(|(suffix, format)| {
        let (namespace, path) = resource_name(name, "filament/model/", suffix)?;
        // Filament's model registry keys models by their file name within the namespace.
        let name = path.rsplit('/').next()?;
        Some((namespace, name, format))
    })
}

/// Reads the supported data-only Fabric generation and loot contracts.
/// Other JARs return None so the caller can report its usual inventory error.
pub fn fabric_worldgen(jar: &Path) -> Result<Option<FabricWorldgen>> {
    read_fabric_worldgen(&mut ZipArchive::new(JarReader::open(jar)?)?, false)
}

/// The id of an FML mod's first `[[mods]]` entry in `META-INF/neoforge.mods.toml` or
/// `META-INF/mods.toml`, as `fabric.mod.json`'s `{"id": ...}`.
fn fml_identity(archive: &mut ZipArchive<impl std::io::Read + std::io::Seek>) -> Result<Value> {
    for name in ["META-INF/neoforge.mods.toml", "META-INF/mods.toml"] {
        let Ok(mut entry) = archive.by_name(name) else { continue };
        let mut text = String::new();
        std::io::Read::read_to_string(&mut entry, &mut text)?;
        let table: toml::Table = text.parse().map_err(|error| format!("{name}: {error}"))?;
        let id = table
            .get("mods")
            .and_then(toml::Value::as_array)
            .and_then(|mods| mods.first())
            .and_then(|first| first.get("modId"))
            .and_then(toml::Value::as_str)
            .ok_or_else(|| format!("{name}: sin modId"))?;
        return Ok(serde_json::json!({ "id": id }));
    }
    Err("el JAR no tiene fabric.mod.json ni mods.toml".into())
}

/// An older Minecraft's own tags, biomes and loot, which `remap::official::library_jar` keeps beside its classes.
#[derive(Default)]
pub struct ReleaseTags {
    pub biomes: Vec<TagDefinition>,
    pub blocks: Vec<TagDefinition>,
    pub items: Vec<TagDefinition>,
    pub entity_types: Vec<TagDefinition>,
    /// `worldgen/biome` files as they are, by id.
    pub biome_definitions: Vec<(String, serde_json::Value)>,
    /// Its loot tables, likewise.
    pub loot_tables: BTreeMap<String, Value>,
}

/// The tags of the instance's Minecraft, for what its mods ask to have the members that version
/// gives it: 1.21.1's `#minecraft:dirt` has the grass block, 26.3's does not.
// shortcut: a member only the newer version has stays; remove those when a mod depends on one.
pub fn release_tags(library: &Path) -> Result<ReleaseTags> {
    let mut archive = ZipArchive::new(std::fs::File::open(library)?)?;
    let names: Vec<String> = archive.file_names().map(str::to_owned).collect();
    let mut result = ReleaseTags::default();
    for path in names {
        if let Some((namespace, name)) = worldgen_resource_name(&path, "worldgen/biome/") {
            let id = format!("{namespace}:{name}");
            result.biome_definitions.push((id, read_json(&mut archive, &path)?));
            continue;
        }
        if let Some((namespace, name)) = worldgen_resource_name(&path, LOOT_PREFIX) {
            result.loot_tables.insert(format!("{namespace}:{name}"), read_json(&mut archive, &path)?);
            continue;
        }
        for (named, registry, tags) in [
            (biome_tag_name(&path), "biomas", &mut result.biomes),
            (block_tag_name(&path), "bloques", &mut result.blocks),
            (worldgen_resource_name(&path, "tags/item/"), "ítems", &mut result.items),
            (worldgen_resource_name(&path, "tags/entity_type/"), "tipos de entidad", &mut result.entity_types),
        ] {
            let Some((namespace, name)) = named else { continue };
            let mut tag: TagDefinition = read_json(&mut archive, &path)?;
            tag.set_name(format!("{namespace}:{name}"), registry)
                .map_err(|error| format!("{path}: {error}"))?;
            tag.optional();
            tags.push(tag);
        }
    }
    Ok(result)
}

/// The data of a code mod, whose code `verify_code_mod` has checked.
pub fn fabric_code_mod_data(jar: &Path) -> Result<Option<FabricWorldgen>> {
    // Diagnostic only: a code mod runs without its data, to see what its code asks of the host.
    if std::env::var_os("PUMPKIN_AOT_SKIP_DATA").is_some() {
        return Ok(None);
    }
    let _loaded = LoadedMods(LOADED_MODS.with(|loaded| loaded.replace(Some(mods_beside(jar)))));
    read_fabric_worldgen(&mut ZipArchive::new(JarReader::open(jar)?)?, true)
}

thread_local! {
    /// The mods of the instance whose data is being read, for NeoForge's and Forge's load
    /// conditions.
    static LOADED_MODS: std::cell::RefCell<Option<std::collections::BTreeSet<String>>> =
        const { std::cell::RefCell::new(None) };
}

/// Puts back the loaded mods of an outer read.
struct LoadedMods(Option<std::collections::BTreeSet<String>>);

impl Drop for LoadedMods {
    fn drop(&mut self) {
        LOADED_MODS.with(|loaded| *loaded.borrow_mut() = self.0.take());
    }
}

/// The ids of the mods in the JAR's folder (Fabric's and FML's), with the game's and the
/// loaders'.
fn mods_beside(jar: &Path) -> std::collections::BTreeSet<String> {
    let mut ids: std::collections::BTreeSet<String> =
        ["minecraft", "neoforge", "forge"].map(str::to_owned).into();
    let Some(folder) = jar.parent() else { return ids };
    ids.extend(crate::jar_reader::fabric_mod_ids(folder));
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let Ok(mut archive) = std::fs::File::open(entry.path()).map_err(drop).and_then(|file| ZipArchive::new(file).map_err(drop)) else {
            continue;
        };
        for name in ["META-INF/neoforge.mods.toml", "META-INF/mods.toml"] {
            let mut text = String::new();
            if let Ok(mut file) = archive.by_name(name) {
                let _ = std::io::Read::read_to_string(&mut file, &mut text);
            }
            if let Ok(table) = text.parse::<toml::Table>() {
                for module in table.get("mods").and_then(toml::Value::as_array).into_iter().flatten() {
                    ids.extend(module.get("modId").and_then(toml::Value::as_str).map(str::to_owned));
                }
            }
        }
    }
    ids
}

/// Whether a data file's Fabric, NeoForge, or Forge load conditions hold; `true` when it has
/// none.
fn loads_for_loader(value: &Value, is_fabric: bool) -> Result<bool> {
    fn holds(condition: &Value, loaded: &std::collections::BTreeSet<String>) -> Result<bool> {
        let kind = condition["condition"]
            .as_str()
            .or_else(|| condition["type"].as_str())
            .unwrap_or_default();
        let kind = kind.split_once(':').map_or(kind, |(_, kind)| kind);
        Ok(match kind {
            "mod_loaded" => loaded.contains(condition["modid"].as_str().unwrap_or_default()),
            "all_mods_loaded" => condition["values"]
                .as_array()
                .is_some_and(|values| {
                    values
                        .iter()
                        .all(|id| id.as_str().is_some_and(|id| loaded.contains(id)))
                }),
            "any_mod_loaded" | "any_mods_loaded" => condition["values"]
                .as_array()
                .is_some_and(|values| {
                    values
                        .iter()
                        .any(|id| id.as_str().is_some_and(|id| loaded.contains(id)))
                }),
            "not" => !holds(&condition["value"], loaded)?,
            "and" => condition["values"].as_array().into_iter().flatten().map(|value| holds(value, loaded)).collect::<Result<Vec<_>>>()?.into_iter().all(|holds| holds),
            "or" => condition["values"].as_array().into_iter().flatten().map(|value| holds(value, loaded)).collect::<Result<Vec<_>>>()?.into_iter().any(|holds| holds),
            "true" => true,
            "false" => false,
            other => return Err(format!("condición de carga {other} sin modelo").into()),
        })
    }
    let conditions = if is_fabric {
        value
            .get("fabric:load_conditions")
            .or_else(|| value.get("neoforge:conditions"))
            .or_else(|| value.get("forge:conditions"))
    } else {
        value
            .get("neoforge:conditions")
            .or_else(|| value.get("forge:conditions"))
    };
    let Some(conditions) = conditions.and_then(Value::as_array) else {
        return Ok(true);
    };
    let loaded = LOADED_MODS.with(|loaded| loaded.borrow().clone()).unwrap_or_default();
    for condition in conditions {
        if !holds(condition, &loaded)? {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
fn loads(value: &Value) -> Result<bool> {
    loads_for_loader(value, value.get("fabric:load_conditions").is_some())
}

fn is_mc_1_21(metadata: &Value) -> bool {
    match metadata.get("depends").and_then(|deps| deps.get("minecraft")) {
        Some(Value::String(range)) => range.contains("1.21"),
        Some(Value::Array(ranges)) => ranges
            .iter()
            .any(|range| range.as_str().is_some_and(|range| range.contains("1.21"))),
        _ => false,
    }
}

// The command compiler uses this entry after verifying the same archive's initializers.
pub(crate) fn read_fabric_worldgen(
    archive: &mut ZipArchive<impl std::io::Read + std::io::Seek>,
    command_initializers_verified: bool,
) -> Result<Option<FabricWorldgen>> {
    // A Fabric mod, or an FML one (NeoForge's or Forge's metadata), with data.
    let is_fabric = archive.index_for_name("fabric.mod.json").is_some();
    let metadata = is_fabric
        || ["META-INF/neoforge.mods.toml", "META-INF/mods.toml"]
            .iter()
            .any(|name| archive.index_for_name(name).is_some());
    if !metadata
        || !archive.file_names().any(|name| {
            worldgen_entry(name)
                || name
                    .split_once('/')
                    .is_some_and(|(_, relative)| worldgen_entry(relative))
        })
    {
        return Ok(None);
    }
    let pack: Value = if archive.index_for_name("pack.mcmeta").is_some() {
        read_json(archive, "pack.mcmeta")?
    } else {
        Value::Null
    };
    let overlays = active_directories(&pack)?;
    let mut entries = BTreeMap::new();
    let names: Vec<String> = archive
        .file_names()
        .filter(|name| !name.ends_with('/'))
        .map(str::to_owned)
        .collect();
    for physical in names.iter().map(String::as_str) {
        let (logical, priority) = if physical.starts_with("data/") {
            (physical, 0)
        } else if let Some((folder, relative)) = physical.split_once('/')
            && relative.starts_with("data/")
            && let Some(&priority) = overlays.get(folder)
        {
            (relative, priority)
        } else {
            continue;
        };
        // NeoForge's and Forge's load conditions leave out a file whose mods are absent.
        // Raw bytes: `read_resource_with_limit` drops the condition keys.
        let mut bytes = Vec::new();
        if physical.ends_with(".json")
            && let Ok(file) = archive.by_name(physical)
            && std::io::Read::read_to_end(&mut std::io::Read::take(file, 1 << 20), &mut bytes).is_ok()
            && let Ok(value) = serde_json::from_slice::<Value>(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
            && !loads_for_loader(&value, is_fabric).map_err(|error| format!("{physical}: {error}"))?
        {
            continue;
        }
        let entry = entries
            .entry(logical.to_owned())
            .or_insert((priority, physical.to_owned()));
        if priority > entry.0 {
            *entry = (priority, physical.to_owned());
        }
    }
    if !entries.keys().any(|name| worldgen_entry(name)) {
        return Ok(None);
    }

    // An FML mod has no `fabric.mod.json`: its first `[[mods]]` entry gives its id.
    let metadata: Value = if archive.index_for_name("fabric.mod.json").is_some() {
        read_fabric_metadata(archive)?
    } else {
        fml_identity(archive)?
    };
    let is_1_21 = is_mc_1_21(&metadata);
    let namespace = command_initializers_verified
        .then(|| metadata["id"].as_str().map(str::to_owned))
        .flatten();
    let _namespace = CodeNamespace(CODE_NAMESPACE.with(|code| code.replace(namespace)));
    for field in ["jars", "languageAdapters"] {
        // A code mod's nested libraries were checked with its code and compile with it.
        if field == "jars" && command_initializers_verified {
            continue;
        }
        if metadata.get(field).is_some_and(|value| {
            !value.as_array().is_some_and(Vec::is_empty)
                && !value.as_object().is_some_and(serde_json::Map::is_empty)
        }) {
            return Err(
                format!("fabric.mod.json: {field} requiere ejecutar o transformar Java").into(),
            );
        }
    }
    crate::aot::inert_fabric::verify_access_widener(archive, &metadata)?;
    if metadata["environment"] == "client" {
        return Err("fabric.mod.json: el mod es exclusivo del cliente".into());
    }
    for field in ["filter", "features"] {
        if pack.get(field).is_some() {
            return Err(format!("pack.mcmeta: {field} fuera del contrato").into());
        }
    }
    let mut result = FabricWorldgen::default();
    if !command_initializers_verified {
        let has_initializer = match crate::aot::inert_fabric::verify(archive, &metadata) {
            Ok(has_initializer) => has_initializer,
            Err(inert_error) => match inspect_entrypoints(archive, &metadata) {
                Ok(Some(commands)) => {
                    result.commands = commands;
                    true
                }
                commands => {
                    let commands = commands.map_or_else(
                        |error| error.to_string(),
                        |_| "sin registro de comandos".to_owned(),
                    );
                    let content = crate::aot::inert_fabric::verify_empty_mixins(archive, &metadata)
                        .and_then(|()| crate::aot::fabric_content::read_content(archive, &metadata))
                        .map_err(|error| {
                            format!("{inert_error}; registro de comandos: {commands}; contenido: {error}")
                        })?;
                    if content.is_empty() {
                        return Err(
                            format!("{inert_error}; registro de comandos: {commands}").into()
                        );
                    }
                    result.content = content;
                    true
                }
            },
        };
        let non_resource = {
            let names: Vec<String> = archive.file_names().map(str::to_owned).collect();
            // A service whose interface lives in this JAR is only loaded by this JAR's code,
            // which `inert_fabric::verify` has just checked.
            let own_service = |name: &str| {
                has_initializer
                    && name
                        .strip_prefix("META-INF/services/")
                        .is_some_and(|service| {
                            names.contains(&format!("{}.class", service.replace('.', "/")))
                        })
            };
            let mut entries = names.iter().filter(|name| {
                name.ends_with(".jar")
                    || name.ends_with(".class")
                        && (!has_initializer || name.starts_with("META-INF/versions/"))
                    || name.starts_with("META-INF/services/")
                        && !name.ends_with('/')
                        && !own_service(name)
            });
            entries
                .next()
                .map(|name| (name.to_owned(), entries.next().is_some()))
        };
        if let Some((path, has_more)) = non_resource
            && (has_initializer
                || has_more
                || !crate::aot::inert_fabric::verify_resource_wrapper(archive, &path)?)
        {
            return Err(format!("{path}: código Java fuera del contrato de generación").into());
        }
    }
    let mut types = BTreeMap::new();
    let mut definitions = Vec::new();
    'entries: for (name, (_, physical)) in entries {
        // Minecraft 26.3 discovers resources only in the singular directories of 1.21, so the
        // plural ones that older packs keep beside them are never read.
        if resource_name(&name, "functions/", ".mcfunction").is_some()
            || resource_name(&name, "structures/", ".nbt").is_some()
            || [
                "advancements/",
                "loot_tables/",
                "recipes/",
                "predicates/",
                "item_modifiers/",
                "tags/functions/",
                "tags/blocks/",
                "tags/items/",
                "tags/entity_types/",
                "tags/fluids/",
                "tags/game_events/",
            ]
            .iter()
            .any(|prefix| worldgen_resource_name(&name, prefix).is_some())
        {
            continue;
        }
        // The shared map-viewer metadata has no Minecraft server registry.
        if matches!(
            name.as_str(),
            "data/c/worldgen/biome_colors.json" | "data/c/worldgen/structure_icons.json"
        ) || worldgen_resource_name(&name, "worldgen/configured_surface_builder/").is_some()
        {
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "predicate/") {
            let predicate = read_json(archive, &physical)?;
            super::predicates::validate(&predicate)
                .map_err(|error| format!("{physical}: {error}"))?;
            result
                .predicates
                .insert(format!("{namespace}:{key}"), predicate);
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "item_modifier/") {
            let modifier: Value = read_json(archive, &physical)?;
            // The typed `set_components`/`set_count` contract, or any function list the loot
            // parser reads strictly (`sequence`, `filtered`, `set_attributes`…).
            let typed = modifier
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| {
                    matches!(
                        kind.strip_prefix("minecraft:").unwrap_or(kind),
                        "set_components" | "set_count"
                    )
                });
            if !typed && pumpkin_util::loot_table::parser::parse_item_functions(&modifier).is_none()
            {
                return Err(
                    format!("{physical}: tipo de modificador de ítem fuera del contrato").into(),
                );
            }
            result
                .item_modifiers
                .insert(format!("{namespace}:{key}"), modifier);
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "trial_spawner/") {
            let config: Value = read_json(archive, &physical)?;
            if !config.is_object() {
                return Err(
                    format!("{physical}: configuración de generador de pruebas inválida").into(),
                );
            }
            result
                .trial_spawners
                .insert(format!("{namespace}:{key}"), config);
            continue;
        }
        for (prefix, registry) in [
            ("tags/instrument/", "minecraft:instrument"),
            ("tags/loot_table/", "minecraft:loot_table"),
            ("tags/memory_module_type/", "minecraft:memory_module_type"),
            ("tags/activity/", "minecraft:activity"),
            ("tags/painting_variant/", "minecraft:painting_variant"),
            ("tags/point_of_interest_type/", "minecraft:point_of_interest_type"),
        ] {
            if let Some((namespace, key)) = worldgen_resource_name(&name, prefix) {
                let tag: Value = read_json(archive, &physical)?;
                if tag
                    .get("replace")
                    .is_some_and(|replace| replace != &Value::Bool(false))
                {
                    return Err(format!("{physical}: etiqueta con replace").into());
                }
                let values = tag
                    .get("values")
                    .and_then(Value::as_array)
                    .and_then(|values| {
                        values
                            .iter()
                            .map(|value| {
                                value
                                    .as_str()
                                    .or_else(|| value.get("id").and_then(Value::as_str))
                                    .map(str::to_owned)
                            })
                            .collect::<Option<Vec<_>>>()
                    })
                    .ok_or_else(|| format!("{physical}: etiqueta fuera del contrato"))?;
                result
                    .named_tags
                    .entry(registry.to_owned())
                    .or_default()
                    .entry(format!("{namespace}:{key}"))
                    .or_default()
                    .extend(values);
                continue 'entries;
            }
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "slot_source/") {
            let source: Value = read_json(archive, &physical)?;
            if !source.get("type").is_some_and(Value::is_string) {
                return Err(format!("{physical}: fuente de ranuras sin type").into());
            }
            result
                .slot_sources
                .insert(format!("{namespace}:{key}"), source);
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "villager_trade/") {
            let trade: Value = serde_json::from_slice(&read_resource_with_limit(
                archive,
                &physical,
                LOOT_TABLE_LIMIT,
            )?)
            .map_err(|error| format!("{physical}: {error}"))?;
            let item = |field: &str| {
                trade
                    .get(field)
                    .and_then(|cost| cost.get("id"))
                    .is_some_and(Value::is_string)
            };
            if !item("wants")
                || !item("gives")
                || trade.get("additional_wants").is_some() && !item("additional_wants")
            {
                return Err(format!("{physical}: oferta de aldeano fuera del contrato").into());
            }
            result
                .villager_trades
                .insert(format!("{namespace}:{key}"), trade);
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "tags/villager_trade/") {
            let tag: Value = read_json(archive, &physical)?;
            // Vanilla tags from mods append; a replacing tag would drop the vanilla trades.
            if tag
                .get("replace")
                .is_some_and(|replace| replace != &Value::Bool(false))
            {
                return Err(format!("{physical}: etiqueta de ofertas con replace").into());
            }
            let values = tag
                .get("values")
                .and_then(Value::as_array)
                .and_then(|values| {
                    values
                        .iter()
                        .map(|value| {
                            value
                                .as_str()
                                .or_else(|| value.get("id").and_then(Value::as_str))
                                .map(str::to_owned)
                        })
                        .collect::<Option<Vec<_>>>()
                })
                .ok_or_else(|| format!("{physical}: etiqueta de ofertas fuera del contrato"))?;
            result
                .villager_trade_tags
                .entry(format!("{namespace}:{key}"))
                .or_default()
                .extend(values);
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, LOOT_PREFIX) {
            let table: Value = serde_json::from_slice(&read_resource_with_limit(
                archive,
                &physical,
                LOOT_TABLE_LIMIT,
            )?)
            .map_err(|error| format!("{physical}: {error}"))?;
            let Some(fields) = table.as_object() else {
                return Err(format!("{physical}: se requiere un objeto de tabla de botín").into());
            };
            if fields.get("type").is_some_and(|context| {
                !context.as_str().is_some_and(|context| {
                    matches!(
                        context.strip_prefix("minecraft:").unwrap_or(context),
                        "archaeology"
                            | "block"
                            | "chest"
                            | "entity"
                            | "equipment"
                            | "fishing"
                            | "generic"
                            | "vault"
                    ) || CODE_NAMESPACE.with(|code| {
                        code.borrow().as_deref().zip(context.split_once(':')).is_some_and(
                            |(expected, (space, _))| expected == space,
                        )
                    })
                })
            }) {
                return Err(
                    format!("{physical}: tipo de tabla de botín fuera del contrato").into(),
                );
            }
            result
                .loot_tables
                .insert(format!("{namespace}:{key}"), table);
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "recipe/") {
            result
                .recipes
                .insert(format!("{namespace}:{key}"), read_json(archive, &physical)?);
            continue;
        }
        for (prefix, registry) in [
            ("world_clock/", &mut result.world_clocks),
            ("timeline/", &mut result.timelines),
        ] {
            if let Some((namespace, key)) = worldgen_resource_name(&name, prefix) {
                let value: Value = read_json(archive, &physical)?;
                if namespace == "minecraft" || !value.is_object() {
                    return Err(
                        format!("{physical}: se requiere un objeto con namespace propio").into(),
                    );
                }
                registry.insert(format!("{namespace}:{key}"), value);
                continue 'entries;
            }
        }
        for (prefix, registry) in [
            ("worldgen/material_rule/", &mut result.noise.materials.rules),
            (
                "worldgen/material_condition/",
                &mut result.noise.materials.conditions,
            ),
        ] {
            if let Some((namespace, key)) = worldgen_resource_name(&name, prefix) {
                let id = format!("{namespace}:{key}");
                if namespace == "minecraft"
                    && (prefix != "worldgen/material_rule/"
                        || !super::material::REPLACEABLE_RULES.contains(&id.as_str()))
                {
                    return Err(format!(
                        "{physical}: se requieren recursos de material con namespace propio"
                    )
                    .into());
                }
                let value = if prefix == "worldgen/material_rule/" {
                    let bytes = read_resource_with_limit(archive, &physical, MATERIAL_RULE_LIMIT)?;
                    serde_json::from_slice(&bytes)
                        .map_err(|error| format!("{physical}: {error}"))?
                } else {
                    read_json(archive, &physical)?
                };
                registry.insert(id, value);
                continue 'entries;
            }
        }
        for (prefix, target) in [
            ("worldportal/portal/", &mut result.world_portals),
            ("dimensionfixer/alias/", &mut result.dimension_aliases),
            ("dimensionfixer/tweak/", &mut result.dimension_tweaks),
        ] {
            if let Some((namespace, key)) = worldgen_resource_name(&name, prefix) {
                let value: Value = read_json(archive, &physical)?;
                if !value.is_object() {
                    return Err(format!("{physical}: se esperaba un objeto JSON").into());
                }
                target.insert(format!("{namespace}:{key}"), value);
                continue 'entries;
            }
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "filament/block/") {
            let block = FilamentBlock::parse(&read_resource(archive, &physical)?)
                .map_err(|error| format!("{physical}: {error}"))?;
            result
                .filament_blocks
                .insert(format!("{namespace}:filament/block/{key}"), block);
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "filament/decoration/") {
            let decoration = FilamentBlock::parse_decoration(&read_resource(archive, &physical)?)
                .map_err(|error| format!("{physical}: {error}"))?;
            result
                .filament_blocks
                .insert(format!("{namespace}:filament/decoration/{key}"), decoration);
            continue;
        }
        if worldgen_resource_name(&name, "filament/entity/").is_some() {
            let entity = FilamentEntity::parse(&read_resource(archive, &physical)?)
                .map_err(|error| format!("{physical}: {error}"))?;
            let id = entity.id.clone();
            if result
                .filament_entities
                .insert(id.clone(), entity)
                .is_some()
            {
                return Err(format!("{physical}: entidad de Filament duplicada {id}").into());
            }
            continue;
        }
        if worldgen_resource_name(&name, "filament/item/").is_some() {
            let item = FilamentItem::parse(&read_resource(archive, &physical)?)
                .map_err(|error| format!("{physical}: {error}"))?;
            let id = item.id.clone();
            if result.filament_items.insert(id.clone(), item).is_some() {
                return Err(format!("{physical}: ítem de Filament duplicado {id}").into());
            }
            continue;
        }
        if let Some((namespace, key, format)) = filament_model_entry(&name) {
            let id = format!("{namespace}:{key}");
            if result
                .filament_models
                .insert(
                    id.clone(),
                    FilamentModel {
                        format,
                        entry: physical.clone(),
                    },
                )
                .is_some()
            {
                return Err(format!("{physical}: modelo de Filament duplicado {id}").into());
            }
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "dialog/") {
            let dialog = FabricDialog::parse(namespace, &read_resource(archive, &physical)?)
                .map_err(|error| format!("{physical}: {error}"))?;
            result.dialogs.insert(format!("{namespace}:{key}"), dialog);
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "trim_pattern/") {
            let mut pattern: Value = read_json(archive, &physical)?;
            if !pattern["asset_id"].as_str().is_some_and(valid_resource_id)
                || !pattern.get("decal").is_none_or(Value::is_boolean)
            {
                return Err(format!("{physical}: asset_id o decal inválidos").into());
            }
            super::dialogs::text(&pattern["description"], "description")
                .map_err(|error| format!("{physical}: {error}"))?;
            let fields = pattern.as_object_mut().expect("pattern has an asset_id");
            fields.entry("decal").or_insert(Value::Bool(false));
            result
                .trim_patterns
                .insert(format!("{namespace}:{key}"), pattern);
            continue;
        }
        if worldgen_resource_name(&name, "painting_variant/").is_some() {
            let variant: Value = read_json(archive, &physical)?;
            if !variant["asset_id"].as_str().is_some_and(valid_resource_id)
                || !variant["width"]
                    .as_i64()
                    .is_some_and(|width| (1..=16).contains(&width))
                || !variant["height"]
                    .as_i64()
                    .is_some_and(|height| (1..=16).contains(&height))
            {
                return Err(
                    format!("{physical}: variante de pintura fuera del contrato").into(),
                );
            }
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "enchantment/") {
            let enchantment = FabricEnchantment::parse(
                namespace,
                &read_resource_with_limit(archive, &physical, ENCHANTMENT_LIMIT)?,
            )
            .map_err(|error| format!("{physical}: {error}"))?;
            result
                .enchantments
                .insert(format!("{namespace}:{key}"), enchantment);
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "damage_type/") {
            let damage = FabricDamageType::parse(namespace, &read_resource(archive, &physical)?)
                .map_err(|error| format!("{physical}: {error}"))?;
            result
                .damage_types
                .insert(format!("{namespace}:{key}"), damage);
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "worldgen/noise/") {
            if namespace == "minecraft" {
                return Err(format!(
                    "{physical}: se requieren parámetros de ruido con namespace propio"
                )
                .into());
            }
            result
                .noise
                .parameters
                .insert(format!("{namespace}:{key}"), read_json(archive, &physical)?);
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "worldgen/noise_settings/") {
            let id = format!("{namespace}:{key}");
            if namespace == "minecraft" && !is_builtin_noise_settings(&id) {
                return Err(format!("{physical}: ajustes vanilla desconocidos {id}").into());
            }
            let bytes = read_resource_with_limit(archive, &physical, NOISE_SETTINGS_LIMIT)?;
            let settings =
                serde_json::from_slice(&bytes).map_err(|error| format!("{physical}: {error}"))?;
            result.noise.settings.insert(id, settings);
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "worldgen/density_function/")
        {
            let bytes = read_resource_with_limit(archive, &physical, DENSITY_FUNCTION_LIMIT)?;
            let function =
                serde_json::from_slice(&bytes).map_err(|error| format!("{physical}: {error}"))?;
            result
                .noise
                .functions
                .insert(format!("{namespace}:{key}"), function);
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "advancement/") {
            let bytes = read_resource_with_limit(archive, &physical, ADVANCEMENT_LIMIT)?;
            let mut value: Value =
                serde_json::from_slice(&bytes).map_err(|error| format!("{physical}: {error}"))?;
            if let Some(code_ns) = CODE_NAMESPACE.with(|code| code.borrow().clone()) {
                wrap_code_triggers(&mut value, &code_ns);
            }
            let advancement: FabricAdvancement =
                serde_json::from_value(value).map_err(|error| format!("{physical}: {error}"))?;
            advancement
                .validate()
                .map_err(|error| format!("{physical}: {error}"))?;
            result
                .advancements
                .insert(format!("{namespace}:{key}"), advancement);
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "worldgen/structure_set/") {
            let mut set: FabricStructureSet = read_json(archive, &physical)?;
            set.name = format!("{namespace}:{key}");
            set.validate()
                .map_err(|error| format!("{physical}: {error}"))?;
            // Vanilla accepts an empty list and never places a set without structures.
            if !set.structures.is_empty() {
                result.structure_sets.push(set);
            }
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "worldgen/structure/") {
            // `minecraft:` names replace vanilla jigsaw structures or add new ones; the host
            // rejects replacing structures whose vanilla generator is not jigsaw.
            let mut definition: FabricStructure =
                serde_json::from_value(read_feature_json(archive, &physical)?)
                    .map_err(|error| format!("{physical}: {error}"))?;
            definition
                .validate()
                .map_err(|error| format!("{physical}: {error}"))?;
            result
                .structures
                .insert(format!("{namespace}:{key}"), definition);
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "worldgen/processor_list/") {
            let mut list: FabricProcessorList =
                serde_json::from_value(read_feature_json(archive, &physical)?)
                    .map_err(|error| format!("{physical}: {error}"))?;
            list.validate()
                .map_err(|error| format!("{physical}: {error}"))?;
            result
                .processor_lists
                .insert(format!("{namespace}:{key}"), list);
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "worldgen/template_pool/") {
            let mut pool: FabricTemplatePool =
                serde_json::from_value(read_feature_json(archive, &physical)?)
                    .map_err(|error| format!("{physical}: {error}"))?;
            pool.validate()
                .map_err(|error| format!("{physical}: {error}"))?;
            // A private namespace keeps hoisted features apart from vanilla and pack names.
            let inline = pool.take_inline_features(|index| {
                format!("pumpkin_hybrid_pool:{namespace}/{key}/{index}")
            });
            for (feature_name, raw) in inline {
                let fingerprint = digest(serde_json::to_vec(&raw)?.as_slice())?;
                let mut definition: PlacedDefinition =
                    serde_json::from_value(raw).map_err(|error| format!("{physical}: {error}"))?;
                definition
                    .validate()
                    .map_err(|error| format!("{physical}: {error}"))?;
                result.placed_features.push(FabricPlacedFeature {
                    name: feature_name,
                    definition,
                    fingerprint,
                });
            }
            result
                .template_pools
                .insert(format!("{namespace}:{key}"), pool);
            continue;
        }
        if let Some((namespace, key)) = resource_name(&name, "structure/", ".nbt") {
            let bytes = read_resource_with_limit(archive, &physical, STRUCTURE_TEMPLATE_LIMIT)?;
            read_gzip_compound_tag(Cursor::new(&bytes))
                .map_err(|error| format!("{physical}: {error}"))?;
            result
                .structure_templates
                .insert(format!("{namespace}:{key}"), bytes);
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "worldgen/biome/") {
            let biome =
                FabricBiome::parse(format!("{namespace}:{key}"), read_json(archive, &physical)?)
                    .map_err(|error| format!("{physical}: {error}"))?;
            result.biomes.push(biome);
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "worldgen/carver/") {
            let id = format!("{namespace}:{key}");
            if namespace == "minecraft" && BuiltinCarver::from_id(&id).is_none() {
                return Err(format!("{physical}: carver vanilla desconocido {id}").into());
            }
            let config = FabricCarver::parse(read_json(archive, &physical)?)
                .map_err(|error| format!("{physical}: {error}"))?;
            result.carvers.insert(id, config);
            continue;
        }
        if let Some((namespace, key)) = resource_name(&name, "function/", ".mcfunction") {
            let bytes = read_resource_with_limit(archive, &physical, FUNCTION_LIMIT)?;
            let commands = parse_function(&physical, &bytes)?;
            result
                .functions
                .bodies
                .insert(format!("{namespace}:{key}"), commands);
            continue;
        }
        for (tag_name, registry, tags) in [
            (biome_tag_name(&name), "biomas", &mut result.biome_tags),
            (block_tag_name(&name), "bloques", &mut result.block_tags),
            (
                worldgen_resource_name(&name, "tags/item/"),
                "ítems",
                &mut result.item_tags,
            ),
            (
                worldgen_resource_name(&name, "tags/entity_type/"),
                "tipos de entidad",
                &mut result.entity_type_tags,
            ),
            (
                worldgen_resource_name(&name, "tags/worldgen/structure/"),
                "estructuras",
                &mut result.structure_tags,
            ),
            (
                worldgen_resource_name(&name, "tags/timeline/"),
                "líneas temporales",
                &mut result.timeline_tags,
            ),
            (
                worldgen_resource_name(&name, "tags/function/"),
                "funciones",
                &mut result.functions.tags,
            ),
            (
                worldgen_resource_name(&name, "tags/damage_type/"),
                "tipos de daño",
                &mut result.damage_type_tags,
            ),
            (
                worldgen_resource_name(&name, "tags/enchantment/"),
                "encantamientos",
                &mut result.enchantment_tags,
            ),
        ] {
            if let Some((namespace, name)) = tag_name {
                if registry == "líneas temporales" && namespace == "minecraft" {
                    return Err(format!(
                        "{physical}: se requiere una etiqueta con namespace propio"
                    )
                    .into());
                }
                let mut tag: TagDefinition = read_json(archive, &physical)?;
                tag.set_name(format!("{namespace}:{name}"), registry)
                    .map_err(|error| format!("{physical}: {error}"))?;
                tags.push(tag);
                continue 'entries;
            }
        }
        if let Some((namespace, kind, key)) = dimension_entry(&name) {
            let id = format!("{namespace}:{key}");
            if kind == "dimension_type" {
                types.insert(id, Some(physical));
            } else {
                definitions.push((id, physical));
            }
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, FEATURE_PREFIX).or_else(|| {
            is_1_21
                .then(|| worldgen_resource_name(&name, "worldgen/configured_feature/"))
                .flatten()
        }) {
            let mut raw = read_feature_json(archive, &physical)?;
            if is_1_21 && worldgen_resource_name(&name, FEATURE_PREFIX).is_none() {
                if let Some(object) = raw.as_object_mut()
                    && object.contains_key("config")
                {
                    object.remove("placement");
                }
                flatten_1_21_feature_configs(&mut raw);
            }
            let fingerprint = digest(serde_json::to_vec(&raw)?.as_slice())?;
            let mut definition: FeatureDefinition =
                serde_json::from_value(raw).map_err(|error| format!("{physical}: {error}"))?;
            definition
                .validate()
                .map_err(|error| format!("{physical}: {error}"))?;
            result.configured_features.insert(
                format!("{namespace}:{key}"),
                FabricConfiguredFeature {
                    definition,
                    fingerprint,
                },
            );
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, PLACED_FEATURE_PREFIX) {
            let definition = read_feature_json(archive, &physical)?;
            let fingerprint = digest(serde_json::to_vec(&definition)?.as_slice())?;
            let mut definition: PlacedDefinition = serde_json::from_value(definition)
                .map_err(|error| format!("{physical}: {error}"))?;
            definition
                .validate()
                .map_err(|error| format!("{physical}: {error}"))?;
            result.placed_features.push(FabricPlacedFeature {
                name: format!("{namespace}:{key}"),
                definition,
                fingerprint,
            });
            continue;
        }
        if outside_worldgen_registries(&name) || outside_data_registries(&name) {
            continue;
        }
        // shortcut: feature tags (only `can_spawn_from_bone_meal` has a use) are read and their
        // additions unused, so bone meal on grass keeps the vanilla flower list; install them
        // once the bone-meal list can hold pack-defined features.
        if name.starts_with("data/") && name.contains("/tags/worldgen/feature/") {
            read_json::<TagDefinition>(archive, &physical)?;
            continue;
        }
        // Structure set tags: placements read them from the JAR where an exclusion names one.
        if name.starts_with("data/") && name.contains("/tags/worldgen/structure_set/") {
            read_json::<TagDefinition>(archive, &physical)?;
            continue;
        }
        // Repurposed Structures' piece counts and spawner mobs, which the host reads.
        if name.starts_with("data/")
            && matches!(name.split('/').nth(2), Some("rs_pieces_spawn_counts" | "rs_spawners"))
            && name.ends_with(".json")
        {
            read_json::<serde_json::Value>(archive, &physical)?;
            continue;
        }
        return Err(format!("{physical}: recurso fuera del contrato de generación").into());
    }
    for (name, entry) in definitions {
        let definition: Definition = read_json(archive, &entry)?;
        match definition.generator["type"].as_str() {
            Some("minecraft:flat") => validate_flat_generator(&definition.generator),
            Some("minecraft:noise") => validate_noise_generator(&definition.generator),
            _ => Err("se requiere un generador minecraft:flat o minecraft:noise".into()),
        }
        .map_err(|error| format!("{entry}: {error}"))?;
        let type_name =
            resource_id(&definition.type_name).map_err(|error| format!("{entry}: {error}"))?;
        let vanilla = name.starts_with("minecraft:");
        if vanilla && type_name != name {
            return Err(format!("{entry}: se requiere el tipo original {name}").into());
        }
        let properties = if !vanilla
            && matches!(
                type_name.as_str(),
                "minecraft:overworld"
                    | "minecraft:overworld_caves"
                    | "minecraft:the_nether"
                    | "minecraft:the_end"
            ) {
            None
        } else if let Some(type_path) = types.get_mut(&type_name) {
            type_path
                .take()
                .map(|path| read_dimension_type(archive, &path))
                .transpose()?
        } else if vanilla || !type_name.starts_with("minecraft:") {
            None
        } else {
            return Err(
                format!("{entry}: tipo de dimensión vanilla desconocido {type_name}").into(),
            );
        };
        result.dimensions.push(DimensionDefinition {
            name,
            type_name,
            generator: definition.generator,
            properties,
        });
    }
    for (name, path) in types {
        let Some(path) = path else { continue };
        if !name.starts_with("minecraft:") {
            result
                .standalone_dimension_types
                .insert(name, read_dimension_type(archive, &path)?);
            continue;
        }
        let height = VanillaDimensionHeight::parse(read_json(archive, &path)?)
            .map_err(|error| format!("{path}: {error}"))?;
        result.dimension_heights.insert(name, height);
    }
    Ok(Some(result))
}

/// The fields of 1.21 dimension types that moved to attributes and timelines: the 26.3 codec
/// ignores them.
const LEGACY_DIMENSION_FIELDS: [&str; 9] = [
    "ultrawarm",
    "natural",
    "piglin_safe",
    "respawn_anchor_works",
    "bed_works",
    "has_raids",
    "effects",
    "cloud_height",
    "fixed_time",
];

fn read_dimension_type(
    archive: &mut zip::ZipArchive<impl std::io::Read + std::io::Seek>,
    path: &str,
) -> Result<DimensionProperties> {
    let mut value: Value = read_json(archive, path)?;
    if let Some(fields) = value.as_object_mut() {
        fields.retain(|key, _| !LEGACY_DIMENSION_FIELDS.contains(&key.as_str()));
    }
    Ok(serde_json::from_value(value).map_err(|error| format!("{path}: {error}"))?)
}

fn validate_flat_generator(generator: &Value) -> Result<()> {
    let object = generator.as_object().ok_or("generador inválido")?;
    if generator["type"] != "minecraft:flat" || object.len() != 2 {
        return Err("se requiere minecraft:flat con ajustes propios".into());
    }
    let settings = generator["settings"]
        .as_object()
        .ok_or("faltan los ajustes planos")?;
    for (key, value) in settings {
        let supported = match key.as_str() {
            "biome" => value.as_str().is_some_and(valid_resource_id),
            "layers" => value.as_array().is_some_and(|layers| {
                layers.iter().all(|layer| {
                    layer.as_object().is_some_and(|layer| {
                        layer.len() == 2
                            && layer.get("block").is_some_and(Value::is_string)
                            && layer
                                .get("height")
                                .and_then(Value::as_u64)
                                .is_some_and(|h| h > 0)
                    })
                })
            }),
            // Pumpkin decorates flat chunks with the biome features; lakes are not supported yet.
            "features" => value.is_boolean(),
            "lakes" => value == false,
            "structure_overrides" => {
                let is_id = |value: &Value| value.as_str().is_some_and(valid_resource_id);
                is_id(value) || value.as_array().is_some_and(|sets| sets.iter().all(is_id))
            }
            // The structure settings of 1.18; the 26.3 codec ignores the key.
            "structures" => true,
            _ => false,
        };
        if !supported {
            return Err(format!("ajuste plano {key} fuera del contrato").into());
        }
    }
    if !settings.contains_key("layers") || !settings.contains_key("biome") {
        return Err("se requieren layers y biome".into());
    }
    Ok(())
}

fn validate_noise_generator(generator: &Value) -> Result<()> {
    if generator.as_object().is_none_or(|object| object.len() != 3) {
        return Err("el generador por ruido requiere type, settings y biome_source".into());
    }
    let settings = generator["settings"]
        .as_str()
        .ok_or("settings debe referenciar una configuración de ruido")?;
    resource_id(settings)?;
    let source = generator["biome_source"]
        .as_object()
        .ok_or("biome_source ausente o inválido")?;
    let valid = match (source.get("type").and_then(Value::as_str), source.len()) {
        (Some("minecraft:fixed"), 2) => source
            .get("biome")
            .and_then(Value::as_str)
            .is_some_and(valid_resource_id),
        (Some("minecraft:multi_noise"), 2) => {
            if let Some(biomes) = source.get("biomes") {
                validate_climate_biomes(biomes)?;
                true
            } else {
                matches!(
                    source.get("preset").and_then(Value::as_str),
                    Some("minecraft:overworld" | "minecraft:nether" | "overworld" | "nether")
                )
            }
        }
        (Some("minecraft:the_end"), 1) => true,
        // Modified Biome Source: a vanilla preset narrowed by biome tags, run by the host.
        (Some("modifiedbiomesource:minecraft_multi_noise"), _) => {
            source.iter().all(|(key, value)| match key.as_str() {
                "type" => true,
                "preset" => matches!(value.as_str(), Some("minecraft:overworld" | "overworld")),
                "mod_support" => value.is_boolean(),
                "allows" | "denies" => {
                    value.is_null()
                        || value
                            .as_str()
                            .is_some_and(|id| valid_resource_id(id.strip_prefix('#').unwrap_or(id)))
                }
                "fallback" => value.as_str().is_some_and(valid_resource_id),
                _ => false,
            }) && source.contains_key("preset")
        }
        _ => false,
    };
    if !valid {
        return Err("biome_source fuera del contrato de ruido".into());
    }
    Ok(())
}

fn validate_climate_biomes(biomes: &Value) -> Result<()> {
    let entries = biomes
        .as_array()
        .filter(|entries| !entries.is_empty())
        .ok_or("biome_source.biomes requiere una lista no vacía")?;
    for (index, entry) in entries.iter().enumerate() {
        let biome_id = entry["biome"].as_str().is_some_and(valid_resource_id);
        if !biome_id || !entry["parameters"].is_object() {
            return Err(
                format!("biome_source.biomes[{index}]: se requiere un bioma y parameters").into(),
            );
        }
    }
    Ok(())
}

/// Worldgen registry directories of 26.3. Vanilla reads nothing else under `worldgen/`, so a
/// pack's older or foreign folders there (`configured_feature/` from 1.20, `biome_overlays/`) are
/// ignored like the server ignores them.
const WORLDGEN_REGISTRIES: [&str; 17] = [
    "biome",
    "block_state_provider",
    "carver",
    "density_function",
    "feature",
    "flat_level_generator_preset",
    "material_condition",
    "material_rule",
    "multi_noise_biome_source_parameter_list",
    "noise",
    "noise_settings",
    "placed_feature",
    "processor_list",
    "structure",
    "structure_set",
    "template_pool",
    "world_preset",
];

/// A resource or tag under `worldgen/` for a folder that is not a 26.3 worldgen registry.
fn outside_worldgen_registries(name: &str) -> bool {
    let parts: Vec<&str> = name.splitn(6, '/').collect();
    let registry = match parts.as_slice() {
        ["data", _, "worldgen", registry, _, ..] => registry,
        ["data", _, "tags", "worldgen", registry, _, ..] => registry,
        _ => return false,
    };
    !WORLDGEN_REGISTRIES.contains(registry)
}

/// The folders of a 26.3 data pack: those of the server JAR's own data, and `function`,
/// `item_modifier` and `dimension`, which only packs fill.
const DATA_FOLDERS: [&str; 47] = [
    "advancement", "banner_pattern", "block_transformer", "cat_sound_variant", "cat_variant",
    "chat_type", "chicken_sound_variant", "chicken_variant", "context_float_provider",
    "context_int_provider", "cow_sound_variant", "cow_variant", "damage_type", "datapacks",
    "decorated_pot_pattern", "dialog", "dimension", "dimension_type", "enchantment",
    "enchantment_provider", "frog_variant", "function", "instrument", "item_modifier",
    "jukebox_song", "loot_table", "painting_variant", "pig_sound_variant", "pig_variant",
    "predicate", "recipe", "structure", "sulfur_cube_archetype", "tags", "test_environment",
    "test_instance", "timeline", "trade_set", "trial_spawner", "trim_material", "trim_pattern",
    "villager_trade", "wolf_sound_variant", "wolf_variant", "world_clock", "worldgen",
    "zombie_nautilus_variant",
];

/// A file in a data folder Minecraft does not read, as Cobblemon's `species`: vanilla's packs
/// ignore it, and a mod reads it through the resource manager with its own code.
fn outside_data_registries(name: &str) -> bool {
    match name.splitn(4, '/').collect::<Vec<_>>().as_slice() {
        ["data", _, folder, _] => !DATA_FOLDERS.contains(folder),
        ["data", _, _] => true,
        _ => false,
    }
}

#[test]
fn only_folders_outside_the_26_3_data_registries_are_ignored() {
    assert!(outside_data_registries("data/cobblemon/species/a.json"));
    assert!(outside_data_registries("data/cobblemon/action_effects/activates/b.json"));
    assert!(outside_data_registries("data/cobblemon/move_weights.json"));
    assert!(!outside_data_registries("data/cobblemon/loot_table/a.json"));
    assert!(!outside_data_registries("data/minecraft/tags/item/a.json"));
    assert!(!outside_data_registries("data/cobblemon/function/a.mcfunction"));
    assert!(!outside_data_registries("pack.mcmeta"));
    // 26.3 ignores the folders named before 1.21.
    assert!(outside_data_registries("data/old/structures/a.nbt"));
}

#[cfg(test)]
mod worldgen_registry_tests {
    use super::outside_worldgen_registries;

    #[test]
    fn only_folders_outside_the_26_3_worldgen_registries_are_ignored() {
        assert!(outside_worldgen_registries(
            "data/geophilic/worldgen/configured_feature/a.json"
        ));
        assert!(outside_worldgen_registries(
            "data/geophilic/worldgen/biome_overlays/b/c.json"
        ));
        assert!(outside_worldgen_registries(
            "data/geophilic/worldgen/configured_feature/_experimental/coal_and_iron.json"
        ));
        assert!(!outside_worldgen_registries(
            "data/geophilic/worldgen/placed_feature/a.json"
        ));
        assert!(!outside_worldgen_registries(
            "data/geophilic/worldgen/feature/a.json"
        ));
        assert!(outside_worldgen_registries(
            "data/minecraft/tags/worldgen/configured_feature/can_spawn_from_bone_meal.json"
        ));
        assert!(!outside_worldgen_registries(
            "data/minecraft/tags/worldgen/feature/can_spawn_from_bone_meal.json"
        ));
        assert!(!outside_worldgen_registries(
            "data/geophilic/loot_table/a.json"
        ));
    }
}
