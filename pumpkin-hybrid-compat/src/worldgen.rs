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
mod fabric;
mod features;
pub mod filament;
pub mod filament_entity;
pub mod filament_item;
mod functions;
pub mod jigsaw_resources;
pub mod jigsaw_structure;
mod material;
mod overlays;
mod predicates;
mod spawns;
mod structure_sets;
mod tags;
pub use advancements::{
    AdvancementProgressPredicate, CombatLocation, Criterion as AdvancementCriterion,
    CustomDataPredicate, FabricAdvancement, Frame as AdvancementFrame, Icon as AdvancementIcon,
    InventoryItem as AdvancementItemPredicate, PlayerCondition as AdvancementPlayerCondition,
};
pub use biomes::{FabricBiome, TemperatureModifier};
pub use carvers::{BuiltinCarver, CarverHeight, FabricCarver, HeightDistribution};
pub use damage_types::{DamageEffects, DamageScaling, DeathMessageType, FabricDamageType};
pub use density::{
    Axis as DensityAxis, Binary, CompiledNoiseRouter, DensityNode, DistanceMetric,
    NoiseNormalization, NoiseParameters, NoiseRegistry, NoiseSettings, Spline, SplineValue, Tiling,
    Unary, is_builtin_noise_settings,
};
pub use dialogs::FabricDialog;
pub(crate) use fabric::read_fabric_worldgen;
pub use fabric::{
    FabricPlacedFeature, FabricWorldgen, HeightRange, Placement, ScanDirection,
    VanillaDimensionHeight, VerticalAnchor, fabric_worldgen,
};
pub use features::{
    BlockSet, ColumnDirection, FabricConfiguredFeature, FeatureDefinition, FeaturePredicate,
    FeatureSource, GeodeDefinition, MultifaceGrowth, PlacedDefinition, PlacedSource,
    SpringFluidState, StateProvider, TemplateEntry, TemplateRotation, ore, tree,
};
pub use functions::FunctionPack;
pub use material::{CompiledMaterial, MaterialBlock, MaterialCondition, MaterialRule, SurfaceType};
pub use predicates::visit_predicate_references;
pub use spawns::{MobSpawns, SpawnCategory};
pub use structure_sets::{FabricStructureSet, FrequencyReduction, PlacementKind, SpreadType};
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
        .by_name(entry)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(format!("{entry}: supera el límite de {limit} bytes").into());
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
