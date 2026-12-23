use crate::{Result, checksum::digest, jar_reader::JarReader};
use pumpkin_util::math::int_provider::IntProvider;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    io::{Read, Seek},
    path::Path,
};
use zip::ZipArchive;

mod advancements;
mod ambient;
mod biomes;
mod carvers;
mod damage_types;
mod density;
mod dialogs;
mod enchantments;
mod fabric;
mod features;
pub mod filament;
pub mod filament_animation;
pub mod filament_blueprint;
pub mod filament_entity;
pub mod filament_item;
pub mod formations;
mod functions;
pub mod jigsaw_resources;
pub mod repurposed_features;
pub mod repurposed_processors;
pub mod jigsaw_structure;
mod material;
mod overlays;
mod predicates;
mod sound_assets;
mod spawns;
mod structure_sets;
mod tags;
pub use advancements::{
    AdvancementProgressPredicate, CombatLocation, Criterion as AdvancementCriterion,
    CustomDataPredicate, FabricAdvancement, Frame as AdvancementFrame,
    InventoryConditions as AdvancementInventoryConditions,
    InventoryItem as AdvancementItemPredicate, KillEntity as AdvancementKillEntity,
    KillPlayer as AdvancementKillPlayer, LocationPlayer as AdvancementLocationPlayer,
    PlayerCondition as AdvancementPlayerCondition, RoleConditions as AdvancementRoleConditions,
};
pub use biomes::{FabricBiome, TemperatureModifier};
pub use carvers::{BuiltinCarver, CarverHeight, CarverKind, FabricCarver, HeightDistribution};
pub use damage_types::{DamageEffects, DamageScaling, DeathMessageType, FabricDamageType};
pub use density::{
    Axis as DensityAxis, Binary, CompiledNoiseRouter, DensityNode, DistanceMetric,
    NoiseNormalization, NoiseParameters, NoiseRegistry, NoiseSettings, Spline, SplineValue, Tiling,
    Unary, is_builtin_noise_settings,
};
pub use dialogs::FabricDialog;
pub use enchantments::{EnchantmentCost, FabricEnchantment, HolderSet};
pub(crate) use fabric::read_fabric_worldgen;
pub use fabric::{
    FabricPlacedFeature, FabricWorldgen, HeightRange, Placement, ScanDirection,
    VanillaDimensionHeight, VerticalAnchor, ReleaseTags, fabric_code_mod_data, fabric_worldgen, release_tags,
};
pub use features::{
    BlockSet, ColumnDirection, FabricConfiguredFeature, FaceDirection, FeatureDefinition,
    FeaturePredicate, FeatureSource, GeodeDefinition, MultifaceGrowth, PlacedDefinition,
    PlacedSource, SpringFluidState, StateProvider, TemplateEntry, TemplateRotation,
    VegetationPatchConfig, ore, tree,
};
pub use functions::FunctionPack;
pub use material::{CompiledMaterial, MaterialBlock, MaterialCondition, MaterialRule, SurfaceType};
pub use predicates::visit_predicate_references;
pub use spawns::{MobSpawns, SpawnCategory};
pub use structure_sets::{
    FabricStructureSet, FrequencyReduction, PlacementKind, SpreadType, structure_set_tag,
};
pub use tags::{TagDefinition, TagEntry};

const NAMESPACE: &str = "everyminingdimension";
const DIMENSIONS: [&str; 3] = [
    "everyminingdimension:overworld_mining_dimension",
    "everyminingdimension:nether_mining_dimension",
    "everyminingdimension:end_mining_dimension",
];

pub fn mining_artifact() -> [&'static str; 4] {
    let mut fields = include_str!("../worldgen-artifacts.lock").split_whitespace();
    std::array::from_fn(|_| fields.next().expect("pinned mining dimension artifact"))
}

#[test]
fn host_runtimes_match_only_their_pinned_jars() {
    let polymer = "b18b0bb66fc8455fbf43f8a54e226952c630ab0cfee433e6585520c0e591538b";
    assert_eq!(host_runtime(polymer), Some("polymer"));
    let aria = "c12698cecc587174dd42481840e9361d5882cb505f38112eee62818eed1ef222";
    assert_eq!(host_runtime(aria), None);
    let worldportal = "5d1a1f919931db388d28315ff3c9905df1f80492d68d89ffff50c97dfc78b070";
    assert_eq!(host_runtime(worldportal), Some("worldportal"));
    let desert = "ce96c0cf2a981394e68a1b6e87f0ec75564a806e6f1320855cc83d6b12eea3ff";
    assert_eq!(host_runtime(desert), None);
    let config = "95cc2bd7a943f910a54baf2f65acde301dcfb3d8aeff2c989c04c416d5a4a1cd";
    assert_eq!(host_runtime(config), Some("forgeconfigapiport"));
    let architectury = "06b9e9cf5395789a00c47332dbb8d502e91286f77974f650a0267440dc401d52";
    assert_eq!(host_runtime(architectury), Some("architectury"));
    let formations = "cc4a456a9f1ab85414a4cb654a29544176f9e74dab4b1882d568342e1f9b84b3";
    assert_eq!(host_runtime(formations), Some("formations"));
    let collective = "1a35813b30f07060a4b8e8abe10d5185e568c2f9edd53e52bfe0592d27ad312b";
    assert_eq!(host_runtime(collective), Some("collective"));
}

/// Pinned runtime libraries whose server behaviour the host reimplements. Forge Config API
/// Port's NightConfig, in its nested JARs, comes with it: the host has its own config files.
/// Filament's own data only repeats vanilla's armor dye recipe and adds an empty item tag.
/// Architectury's server code only fires its own events, so without a mod that uses its API
/// (the profile checks that none does) it does nothing the host must reimplement.
/// Formations' structure types and processors run natively; its other mixins and its tools
/// only apply in a development environment.
/// Collective's API, its config files and its `/collective` command run natively; its mixins
/// only fire its own events for Serilum mods.
/// Ore Growth's blocks, recipes and mixins run natively, with what it uses of SuperMartijn642's
/// Core Lib (registration, recipe conditions) and Config Lib (its TOML file).
/// Repurposed Structures' structure types run natively and its data loads as a data JAR's;
/// MidnightLib's config files and command run natively, its other code is the client's.
pub fn host_runtime(hash: &str) -> Option<&'static str> {
    include_str!("../worldgen-artifacts.lock")
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some((fields.next()?, fields.nth(1)?))
        })
        .find(|&(role, pinned)| {
            matches!(
                role,
                "filament"
                    | "polymer"
                    | "worldportal"
                    | "dimensionfixer"
                    | "modifiedbiomesource"
                    | "forgeconfigapiport"
                    | "architectury"
                    | "formations"
                    | "collective"
                    | "oregrowth"
                    | "supermartijn642corelib"
                    | "supermartijn642configlib"
                    | "repurposed_structures"
                    | "midnightlib"
            ) && pinned == hash
        })
        .map(|(role, _)| role)
}

#[derive(Serialize)]
pub struct DimensionDefinition {
    pub name: String,
    pub type_name: String,
    pub generator: Value,
    /// Properties are attached to one dimension per declared type.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub properties: Option<DimensionProperties>,
}

impl DimensionDefinition {
    pub fn noise_settings(&self) -> Option<&str> {
        if self.generator["type"] == "minecraft:noise" {
            self.generator["settings"].as_str()
        } else {
            None
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DimensionProperties {
    pub min_y: i32,
    pub height: i32,
    pub logical_height: i32,
    pub coordinate_scale: f64,
    pub has_skylight: bool,
    pub has_ceiling: bool,
    #[serde(default)]
    pub has_ender_dragon_fight: bool,
    pub ambient_light: f32,
    pub infiniburn: String,
    pub monster_spawn_light_level: DimensionSpawnLight,
    pub monster_spawn_block_light_limit: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_fixed_time: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skybox: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_clock: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timelines: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attributes: Option<DimensionAttributes>,
}

#[derive(Serialize)]
#[serde(transparent)]
pub struct DimensionSpawnLight {
    pub definition: Value,
    #[serde(skip)]
    pub provider: IntProvider,
}

impl<'de> Deserialize<'de> for DimensionSpawnLight {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let definition = Value::deserialize(deserializer)?;
        let provider =
            features::deserialize_int_provider(&definition).map_err(serde::de::Error::custom)?;
        features::bounds(&provider, "monster_spawn_light_level", 0, 15)
            .map_err(serde::de::Error::custom)?;
        Ok(Self {
            definition,
            provider,
        })
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DimensionAttributes {
    #[serde(
        rename = "minecraft:visual/sky_color",
        skip_serializing_if = "Option::is_none"
    )]
    pub sky_color: Option<String>,
    #[serde(
        rename = "minecraft:visual/fog_color",
        skip_serializing_if = "Option::is_none"
    )]
    pub fog_color: Option<String>,
    #[serde(
        rename = "minecraft:visual/ambient_light_color",
        skip_serializing_if = "Option::is_none"
    )]
    pub ambient_light_color: Option<String>,
    #[serde(
        rename = "minecraft:visual/sky_light_color",
        skip_serializing_if = "Option::is_none"
    )]
    pub sky_light_color: Option<String>,
    #[serde(
        rename = "minecraft:visual/sky_light_factor",
        skip_serializing_if = "Option::is_none"
    )]
    pub sky_light_factor: Option<f32>,
    #[serde(
        rename = "minecraft:gameplay/sky_light_level",
        skip_serializing_if = "Option::is_none"
    )]
    pub sky_light_level: Option<f32>,
    #[serde(
        rename = "minecraft:gameplay/bed_rule",
        skip_serializing_if = "Option::is_none"
    )]
    pub bed_rule: Option<DimensionBedRule>,
    #[serde(
        rename = "minecraft:gameplay/straw_bed_rule",
        skip_serializing_if = "Option::is_none"
    )]
    pub straw_bed_rule: Option<DimensionBedRule>,
    #[serde(
        rename = "minecraft:gameplay/nether_portal_spawns_piglin",
        skip_serializing_if = "Option::is_none"
    )]
    pub nether_portal_spawns_piglin: Option<bool>,
    #[serde(
        rename = "minecraft:gameplay/respawn_anchor_works",
        skip_serializing_if = "Option::is_none"
    )]
    pub respawn_anchor_works: Option<bool>,
    #[serde(
        rename = "minecraft:audio/ambient_sounds",
        skip_serializing_if = "Option::is_none"
    )]
    ambient_sounds: Option<AmbientSounds>,
    #[serde(
        rename = "minecraft:audio/background_music",
        skip_serializing_if = "Option::is_none"
    )]
    background_music: Option<BackgroundMusic>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DimensionBedRule {
    pub can_sleep: BedRuleChoice,
    pub can_set_spawn: BedRuleChoice,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explodes: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destroy_on_use: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destroy_on_leave: Option<bool>,
    #[serde(
        default,
        deserialize_with = "deserialize_bed_message",
        skip_serializing_if = "Option::is_none"
    )]
    pub error_message: Option<serde_json::Value>,
}

fn deserialize_bed_message<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<serde_json::Value>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    if let Some(text) = &value {
        pumpkin_util::text::TextComponent::deserialize(text).map_err(serde::de::Error::custom)?;
    }
    Ok(value)
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BedRuleChoice {
    Always,
    WhenDark,
    Never,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct AmbientSounds {
    #[serde(skip_serializing_if = "Option::is_none")]
    mood: Option<ambient::AmbientMood>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct BackgroundMusic {
    default: Music,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Music {
    max_delay: u32,
    min_delay: u32,
    replace_current_music: bool,
    sound: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    #[serde(rename = "type")]
    type_name: String,
    generator: Value,
}

pub fn mining_dimensions(jar: &Path) -> Result<Vec<DimensionDefinition>> {
    let mut file = JarReader::open(jar)?;
    if digest(&mut file)? != mining_artifact()[2] {
        return Err(format!(
            "{}: se esperaba el JAR original de Every Mining Dimension",
            jar.display()
        )
        .into());
    }
    file.rewind()?;
    let mut archive = ZipArchive::new(file)?;
    DIMENSIONS
        .into_iter()
        .map(|name| {
            let (_, path) = name.split_once(':').expect("namespaced dimension");
            let entry = format!("data/{NAMESPACE}/dimension/{path}.json");
            let definition: Definition = read_json(&mut archive, &entry)?;
            let type_path = format!("{path}_type");
            if definition.type_name != format!("{NAMESPACE}:{type_path}")
                || definition.generator["type"] != "minecraft:flat"
            {
                return Err(
                    format!("{entry}: tipo de dimensión o generador fuera del perfil").into(),
                );
            }
            let entry = format!("data/{NAMESPACE}/dimension_type/{type_path}.json");
            let mut original: Value = read_json(&mut archive, &entry)?;
            original
                .as_object_mut()
                .ok_or("tipo de dimensión minera inválido")?
                .retain(|key, _| {
                    matches!(
                        key.as_str(),
                        "min_y"
                            | "height"
                            | "logical_height"
                            | "coordinate_scale"
                            | "has_skylight"
                            | "has_ceiling"
                            | "has_ender_dragon_fight"
                            | "ambient_light"
                            | "infiniburn"
                            | "monster_spawn_light_level"
                            | "monster_spawn_block_light_limit"
                    )
                });
            let properties =
                serde_json::from_value(original).map_err(|error| format!("{entry}: {error}"))?;
            Ok(DimensionDefinition {
                name: name.to_owned(),
                type_name: definition.type_name,
                generator: definition.generator,
                properties: Some(properties),
            })
        })
        .collect()
}

fn read_json<T: serde::de::DeserializeOwned>(
    archive: &mut ZipArchive<impl Read + Seek>,
    entry: &str,
) -> Result<T> {
    serde_json::from_slice(&read_resource(archive, entry)?)
        .map_err(|error| format!("{entry}: {error}").into())
}

fn read_resource(archive: &mut ZipArchive<impl Read + Seek>, entry: &str) -> Result<Vec<u8>> {
    read_resource_with_limit(archive, entry, 16 * 1024)
}

fn read_resource_with_limit(
    archive: &mut ZipArchive<impl Read + Seek>,
    entry: &str,
    limit: u64,
) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    archive
        .by_name(entry)
        .map_err(|error| format!("{entry}: {error}"))?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(format!("{entry}: supera el límite de {limit} bytes").into());
    }
    // Gson's `JsonReader`, which reads the game's data, skips a leading byte-order mark.
    if entry.ends_with(".json") && bytes.starts_with(b"\xef\xbb\xbf") {
        bytes.drain(..3);
    }
    // Fabric's, NeoForge's, and Forge's load conditions, which `fabric::loads` evaluated: the file
    // loaded, and the readers take it as vanilla's.
    if entry.ends_with(".json")
        && (bytes
            .windows(22)
            .any(|window| window == b"fabric:load_conditions")
            || bytes
                .windows(19)
                .any(|window| window == b"neoforge:conditions")
            || bytes
                .windows(16)
                .any(|window| window == b"forge:conditions"))
        && let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&bytes)
        && let Some(object) = value.as_object_mut()
    {
        object.remove("fabric:load_conditions");
        object.remove("neoforge:conditions");
        object.remove("forge:conditions");
        bytes = serde_json::to_vec(&value)?;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_bounded_spawn_light_providers_without_changing_their_wire_format() {
        let mut source = serde_json::json!({
            "min_y": -64, "height": 384, "logical_height": 384, "coordinate_scale": 1.0,
            "has_skylight": true, "has_ceiling": false, "has_ender_dragon_fight": false,
            "ambient_light": 0.0, "infiniburn": "#minecraft:infiniburn_overworld",
            "monster_spawn_block_light_limit": 0, "monster_spawn_light_level": 7
        });
        let fixed: DimensionProperties = serde_json::from_value(source.clone()).unwrap();
        assert_eq!(serde_json::to_value(fixed).unwrap(), source);

        let field = "monster_spawn_light_level";
        source[field] = serde_json::json!({
            "type": "minecraft:uniform", "min_inclusive": 0, "max_inclusive": 7
        });
        let uniform: DimensionProperties = serde_json::from_value(source.clone()).unwrap();
        assert_eq!(serde_json::to_value(uniform).unwrap(), source);
        source[field]["max_inclusive"] = serde_json::json!(16);
        let error = serde_json::from_value::<DimensionProperties>(source)
            .err()
            .unwrap();
        assert!(error.to_string().contains("0..=15"), "{error}");
    }

    #[test]
    fn reads_dimension_bed_messages_and_preserves_legacy_rules() {
        let source = serde_json::json!({
            "minecraft:gameplay/bed_rule": {
                "can_sleep": "never",
                "can_set_spawn": "never",
                "error_message": "Sleeping is disabled"
            },
            "minecraft:gameplay/straw_bed_rule": {
                "can_sleep": "when_dark",
                "can_set_spawn": "never",
                "destroy_on_leave": false,
                "error_message": {"translate": "block.minecraft.bed.no_sleep"}
            },
            "minecraft:gameplay/nether_portal_spawns_piglin": true
        });
        let attributes: DimensionAttributes = serde_json::from_value(source.clone()).unwrap();
        assert_eq!(serde_json::to_value(attributes).unwrap(), source);
        let legacy = serde_json::json!({
            "minecraft:gameplay/bed_rule": {
                "can_sleep": "never", "can_set_spawn": "never", "explodes": true
            }
        });
        let attributes: DimensionAttributes = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(serde_json::to_value(attributes).unwrap(), legacy);

        let mut invalid = source;
        invalid["minecraft:gameplay/bed_rule"]["error_message"] = serde_json::json!(42);
        assert!(serde_json::from_value::<DimensionAttributes>(invalid).is_err());
    }

    #[test]
    #[ignore = "set PUMPKIN_WORLDGEN_MINING_JAR to the published Every Mining Dimension 3.0.0 JAR"]
    fn reads_original_mining_layers_and_rejects_a_changed_jar() {
        let jar = std::env::var_os("PUMPKIN_WORLDGEN_MINING_JAR").unwrap();
        let jar = Path::new(&jar);
        let definitions = mining_dimensions(jar).unwrap();
        let summary: Vec<_> = definitions
            .iter()
            .map(|definition| {
                let properties = definition.properties.as_ref().unwrap();
                (
                    definition.name.as_str(),
                    properties.min_y,
                    properties.height,
                    definition.generator["settings"]["layers"]
                        .as_array()
                        .unwrap()
                        .last()
                        .unwrap()["block"]
                        .as_str()
                        .unwrap(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                (DIMENSIONS[0], -64, 384, "minecraft:grass_block"),
                (DIMENSIONS[1], 0, 384, "minecraft:netherrack"),
                (DIMENSIONS[2], 0, 384, "minecraft:end_stone"),
            ]
        );

        let scratch = tempfile::tempdir().unwrap();
        let changed = scratch.path().join("changed.jar");
        let mut bytes = std::fs::read(jar).unwrap();
        bytes.push(0);
        std::fs::write(&changed, bytes).unwrap();
        let error = mining_dimensions(&changed).err().unwrap();
        assert!(error.to_string().contains("se esperaba el JAR original"));
    }
}
