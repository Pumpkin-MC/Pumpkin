use super::biomes::FabricBiome;
use super::carvers::{BuiltinCarver, FabricCarver};
use super::damage_types::FabricDamageType;
use super::density::{NoiseRegistry, is_builtin_noise_settings, resource_id};
use super::dialogs::FabricDialog;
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
use pumpkin_util::{HeightMap, math::int_provider::IntProvider};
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
const MATERIAL_RULE_LIMIT: u64 = 64 * 1024;
const ADVANCEMENT_LIMIT: u64 = 128 * 1024;
/// JSON directories that Minecraft 1.21 renamed to the singular form.
const LEGACY_DIRECTORIES: [&str; 11] = [
    "advancements/",
    "recipes/",
    "loot_tables/",
    "predicates/",
    "item_modifiers/",
    "tags/functions/",
    "tags/items/",
    "tags/blocks/",
    "tags/entity_types/",
    "tags/fluids/",
    "tags/game_events/",
];

fn read_feature_json(
    archive: &mut ZipArchive<impl std::io::Read + std::io::Seek>,
    entry: &str,
) -> Result<Value> {
    serde_json::from_slice(&read_resource_with_limit(archive, entry, FEATURE_LIMIT)?)
        .map_err(|error| format!("{entry}: {error}").into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::File, io::Write};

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
    fn ignores_directories_renamed_in_minecraft_1_21() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("renamed.jar");
        let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (entry, body) in [
            (
                "fabric.mod.json",
                r#"{"schemaVersion":1,"id":"legacy","version":"1"}"#,
            ),
            ("data/legacy/advancements/old.json", "not json"),
            ("data/legacy/loot_tables/blocks/old.json", "not json"),
            ("data/legacy/tags/blocks/old.json", "not json"),
            ("data/legacy/structures/old.nbt", "not nbt"),
            (
                "data/legacy/recipe/new.json",
                r#"{"type":"minecraft:crafting_shapeless"}"#,
            ),
        ] {
            jar.start_file(entry, options).unwrap();
            jar.write_all(body.as_bytes()).unwrap();
        }
        jar.finish().unwrap();
        let content = fabric_worldgen(&path).unwrap().unwrap();
        assert!(content.advancements.is_empty() && content.loot_tables.is_empty());
        assert_eq!(content.recipes.len(), 1);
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
    pub placed_features: Vec<FabricPlacedFeature>,
    pub configured_features: BTreeMap<String, FabricConfiguredFeature>,
    pub dimensions: Vec<DimensionDefinition>,
    /// Custom types with no dimension referring to them inside this JAR.
    pub standalone_dimension_types: BTreeMap<String, DimensionProperties>,
    pub dimension_heights: BTreeMap<String, VanillaDimensionHeight>,
    pub biome_tags: Vec<TagDefinition>,
    pub block_tags: Vec<TagDefinition>,
    pub item_tags: Vec<TagDefinition>,
    pub biomes: Vec<FabricBiome>,
    pub carvers: BTreeMap<String, FabricCarver>,
    pub loot_tables: BTreeMap<String, Value>,
    pub item_modifiers: BTreeMap<String, Value>,
    pub predicates: BTreeMap<String, Value>,
    pub recipes: BTreeMap<String, Value>,
    pub world_clocks: BTreeMap<String, Value>,
    pub timelines: BTreeMap<String, Value>,
    pub timeline_tags: Vec<TagDefinition>,
    pub damage_types: BTreeMap<String, FabricDamageType>,
    pub damage_type_tags: Vec<TagDefinition>,
    pub structure_tags: Vec<TagDefinition>,
    pub dialogs: BTreeMap<String, FabricDialog>,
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
    pub height: i32,
    pub logical_height: i32,
    pub environment: Value,
}

impl VanillaDimensionHeight {
    fn parse(mut definition: Value) -> Result<Self> {
        let object = definition
            .as_object_mut()
            .ok_or("tipo de dimensión inválido")?;
        let mut integer = |name: &str| {
            object
                .remove(name)
                .and_then(|value| value.as_i64())
                .and_then(|value| i32::try_from(value).ok())
                .ok_or_else(|| format!("{name}: se requiere un entero"))
        };
        let height = integer("height")?;
        let logical_height = integer("logical_height")?;
        if !(16..=384).contains(&height) || height % 16 != 0 {
            return Err("height: se requiere un múltiplo de 16 entre 16 y 384".into());
        }
        if !(0..=height).contains(&logical_height) {
            return Err("logical_height: fuera de la altura de la dimensión".into());
        }
        Ok(Self {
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
    #[serde(rename = "minecraft:in_square", alias = "in_square")]
    InSquare {},
    #[serde(rename = "minecraft:biome", alias = "biome")]
    Biome {},
    #[serde(rename = "minecraft:rarity_filter", alias = "rarity_filter")]
    RarityFilter { chance: u32 },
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
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScanDirection {
    Down,
    Up,
}

#[derive(Clone, Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum HeightRange {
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
}

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum VerticalAnchor {
    Absolute { absolute: i16 },
    AboveBottom { above_bottom: i8 },
    BelowTop { below_top: i8 },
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
                } = height
                    && inner.get() > i32::MAX as u32
                {
                    return Err("height_range: inner supera el entero positivo de Java".into());
                }
                let (min, max) = match height {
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
                    } => (min_inclusive, max_inclusive),
                };
                for (name, anchor) in [("min_inclusive", min), ("max_inclusive", max)] {
                    if let VerticalAnchor::Absolute { absolute } = anchor
                        && !(-2032..=2031).contains(absolute)
                    {
                        return Err(format!(
                            "{name}: altura absoluta fuera del rango de Minecraft"
                        )
                        .into());
                    }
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
            && (namespace != "minecraft" || matches!(key, "overworld" | "the_nether" | "the_end")))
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
        || worldgen_resource_name(name, "predicate/").is_some()
        || worldgen_resource_name(name, "recipe/").is_some()
        || worldgen_resource_name(name, "world_clock/").is_some()
        || worldgen_resource_name(name, "timeline/").is_some()
        || worldgen_resource_name(name, "tags/timeline/").is_some()
        || worldgen_resource_name(name, "damage_type/").is_some()
        || worldgen_resource_name(name, "tags/damage_type/").is_some()
        || worldgen_resource_name(name, "tags/worldgen/structure/").is_some()
        || worldgen_resource_name(name, "dialog/").is_some()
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

// The command compiler uses this entry after verifying the same archive's initializers.
pub(crate) fn read_fabric_worldgen(
    archive: &mut ZipArchive<impl std::io::Read + std::io::Seek>,
    command_initializers_verified: bool,
) -> Result<Option<FabricWorldgen>> {
    if archive.index_for_name("fabric.mod.json").is_none()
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
    for physical in archive.file_names().filter(|name| !name.ends_with('/')) {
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

    let metadata: Value = read_fabric_metadata(archive)?;
    for field in ["jars", "languageAdapters", "accessWidener", "classTweaker"] {
        if metadata.get(field).is_some_and(|value| {
            !value.as_array().is_some_and(Vec::is_empty)
                && !value.as_object().is_some_and(serde_json::Map::is_empty)
        }) {
            return Err(
                format!("fabric.mod.json: {field} requiere ejecutar o transformar Java").into(),
            );
        }
    }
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
            Err(inert_error) => {
                result.commands = inspect_entrypoints(archive, &metadata)
                    .map_err(|error| format!("{inert_error}; registro de comandos: {error}"))?
                    .ok_or(inert_error)?;
                true
            }
        };
        let non_resource = {
            let mut entries = archive.file_names().filter(|name| {
                name.ends_with(".jar")
                    || name.ends_with(".class")
                        && (!has_initializer || name.starts_with("META-INF/versions/"))
                    || name.starts_with("META-INF/services/") && !name.ends_with('/')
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
        // Minecraft 1.21 renamed these directories to the singular form, and 26.3 no longer reads
        // the plural ones. Packs keep them for older versions, next to the singular copies.
        if resource_name(&name, "functions/", ".mcfunction").is_some()
            || resource_name(&name, "structures/", ".nbt").is_some()
            || LEGACY_DIRECTORIES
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
            if !modifier
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| matches!(kind, "set_components" | "minecraft:set_components"))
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
        if let Some((namespace, key)) = worldgen_resource_name(&name, LOOT_PREFIX) {
            let table: Value = read_json(archive, &physical)?;
            let Some(fields) = table.as_object() else {
                return Err(format!("{physical}: se requiere un objeto de tabla de botín").into());
            };
            if fields.get("type").is_some_and(|context| {
                !context.as_str().is_some_and(|context| {
                    matches!(
                        context.strip_prefix("minecraft:").unwrap_or(context),
                        "block" | "chest" | "entity"
                    )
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
        if worldgen_resource_name(&name, "filament/item/").is_some() {
            let item = FilamentItem::parse(&read_resource(archive, &physical)?)
                .map_err(|error| format!("{physical}: {error}"))?;
            let id = item.id.clone();
            if result.filament_items.insert(id.clone(), item).is_some() {
                return Err(format!("{physical}: ítem de Filament duplicado {id}").into());
            }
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
            result
                .noise
                .functions
                .insert(format!("{namespace}:{key}"), read_json(archive, &physical)?);
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "advancement/") {
            let bytes = read_resource_with_limit(archive, &physical, ADVANCEMENT_LIMIT)?;
            let advancement: FabricAdvancement =
                serde_json::from_slice(&bytes).map_err(|error| format!("{physical}: {error}"))?;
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
            result.structure_sets.push(set);
            continue;
        }
        if let Some((namespace, key)) = worldgen_resource_name(&name, "worldgen/structure/") {
            if namespace == "minecraft" {
                return Err(
                    format!("{physical}: se requiere una estructura con namespace propio").into(),
                );
            }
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
                worldgen_resource_name(&name, "tags/worldgen/structure/"),
                "estructuras",
                &mut result.structure_tags,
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
        if let Some((namespace, key)) = worldgen_resource_name(&name, FEATURE_PREFIX) {
            let raw = read_feature_json(archive, &physical)?;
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
                .map(|path| read_json(archive, &path))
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
                .insert(name, read_json(archive, &path)?);
            continue;
        }
        let height = VanillaDimensionHeight::parse(read_json(archive, &path)?)
            .map_err(|error| format!("{path}: {error}"))?;
        result.dimension_heights.insert(name, height);
    }
    Ok(Some(result))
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
            "features" | "lakes" => value == false,
            "structure_overrides" => {
                let is_id = |value: &Value| value.as_str().is_some_and(valid_resource_id);
                is_id(value) || value.as_array().is_some_and(|sets| sets.iter().all(is_id))
            }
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
