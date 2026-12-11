use super::{
    MaterialBlock,
    density::{NoiseParameters, resource_id},
    fabric::{Placement, validate_placement},
};
use crate::Result;
use pumpkin_util::math::{
    int_provider::{IntProvider, NormalIntProvider},
    pool::Weighted,
    vertical_surface_type::VerticalSurfaceType,
};
use serde::Deserialize;
use std::collections::BTreeMap;

mod geode;
pub use geode::GeodeDefinition;
pub mod ore;
pub mod tree;

pub struct FabricConfiguredFeature {
    pub definition: FeatureDefinition,
    pub fingerprint: String,
}

#[derive(Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum FeatureDefinition {
    #[serde(rename = "minecraft:chorus_plant", alias = "chorus_plant")]
    ChorusPlant {},
    /// A feature of a type a code mod registers, which the feature reader wraps: the host
    /// places it with the mod's compiled `Feature`.
    #[serde(rename = "pumpkin:code_feature")]
    Code {
        feature: String,
        #[serde(default)]
        config: serde_json::Value,
    },
    /// One of Repurposed Structures' features, which the feature reader wraps.
    #[serde(rename = "repurposed_structures:feature")]
    Repurposed {
        rs: super::repurposed_features::RepurposedFeature,
    },
    #[serde(rename = "minecraft:disk", alias = "disk")]
    Disk {
        state_provider: StateProvider,
        target: FeaturePredicate,
        #[serde(deserialize_with = "deserialize_int_provider")]
        radius: IntProvider,
        half_height: u8,
    },
    #[serde(rename = "minecraft:geode", alias = "geode")]
    Geode(Box<GeodeDefinition>),
    #[serde(rename = "minecraft:huge_red_mushroom", alias = "huge_red_mushroom")]
    HugeRedMushroom(Box<HugeMushroom>),
    #[serde(
        rename = "minecraft:huge_brown_mushroom",
        alias = "huge_brown_mushroom"
    )]
    HugeBrownMushroom(Box<HugeMushroom>),
    #[serde(rename = "minecraft:multiface_growth", alias = "multiface_growth")]
    MultifaceGrowth(MultifaceGrowth),
    #[serde(rename = "minecraft:huge_fungus", alias = "huge_fungus")]
    HugeFungus(Box<HugeFungus>),
    #[serde(
        rename = "minecraft:netherrack_replace_blobs",
        alias = "netherrack_replace_blobs"
    )]
    ReplaceBlobs {
        target: MaterialBlock,
        state: MaterialBlock,
        radius: IntProvider,
    },
    #[serde(
        rename = "minecraft:replace_single_block",
        alias = "replace_single_block"
    )]
    ReplaceSingleBlock { targets: Vec<ore::OreTarget> },
    #[serde(
        rename = "minecraft:random_neighbor_spread",
        alias = "random_neighbor_spread"
    )]
    RandomNeighborSpread {
        block: StateProvider,
        accepted_neighbors: BlockSet,
        can_replace: FeaturePredicate,
        #[serde(deserialize_with = "deserialize_int_provider")]
        attempts: IntProvider,
        #[serde(deserialize_with = "deserialize_int_provider")]
        xz_offset: IntProvider,
        #[serde(deserialize_with = "deserialize_int_provider")]
        y_offset: IntProvider,
    },
    /// Vanilla `BlockBlobFeature`, which 26.3's `forest_rock` uses.
    #[serde(rename = "minecraft:block_blob", alias = "block_blob")]
    BlockBlob {
        state: MaterialBlock,
        can_place_on: FeaturePredicate,
    },
    #[serde(rename = "minecraft:spring_feature", alias = "spring_feature")]
    Spring {
        state: SpringFluidState,
        #[serde(default = "requires_block_below")]
        requires_block_below: bool,
        #[serde(default = "spring_rock_count")]
        rock_count: i32,
        #[serde(default = "spring_hole_count")]
        hole_count: i32,
        valid_blocks: BlockSet,
    },
    #[serde(rename = "minecraft:no_op", alias = "no_op")]
    NoOp(EmptyFeature),
    #[serde(rename = "minecraft:ore", alias = "ore")]
    Ore(Box<ore::OreDefinition>),
    #[serde(rename = "minecraft:random_selector", alias = "random_selector")]
    RandomSelector {
        features: Vec<RandomFeatureEntry>,
        default: Box<PlacedSource>,
    },
    #[serde(
        rename = "minecraft:simple_random_selector",
        alias = "simple_random_selector"
    )]
    SimpleRandomSelector { features: Vec<PlacedSource> },
    #[serde(rename = "minecraft:sequence", alias = "sequence")]
    Sequence {
        #[serde(deserialize_with = "placed_set")]
        features: Vec<PlacedSource>,
    },
    #[serde(rename = "minecraft:overlay", alias = "overlay")]
    Overlay {
        #[serde(deserialize_with = "placed_set")]
        features: Vec<PlacedSource>,
    },
    #[serde(rename = "minecraft:template", alias = "template")]
    Template {
        templates: Vec<Weighted<TemplateEntry>>,
    },
    #[serde(rename = "minecraft:simple_block", alias = "simple_block")]
    SimpleBlock {
        to_place: StateProvider,
        schedule_tick: Option<bool>,
    },
    #[serde(rename = "minecraft:tree", alias = "tree")]
    Tree(Box<tree::TreeDefinition>),
    #[serde(rename = "minecraft:block_column", alias = "block_column")]
    BlockColumn {
        layers: Vec<ColumnLayer>,
        direction: ColumnDirection,
        allowed_placement: FeaturePredicate,
        prioritize_tip: bool,
    },
    #[serde(rename = "minecraft:vegetation_patch", alias = "vegetation_patch")]
    VegetationPatch(VegetationPatchConfig),
    #[serde(
        rename = "minecraft:waterlogged_vegetation_patch",
        alias = "waterlogged_vegetation_patch"
    )]
    WaterloggedVegetationPatch(VegetationPatchConfig),
    #[serde(rename = "minecraft:delta_feature", alias = "delta_feature")]
    Delta {
        contents: MaterialBlock,
        rim: MaterialBlock,
        #[serde(deserialize_with = "deserialize_int_provider")]
        size: IntProvider,
        #[serde(deserialize_with = "deserialize_int_provider")]
        rim_size: IntProvider,
    },
    #[serde(rename = "minecraft:fallen_tree", alias = "fallen_tree")]
    FallenTree {
        trunk_provider: StateProvider,
        #[serde(deserialize_with = "deserialize_int_provider")]
        log_length: IntProvider,
        stump_decorators: Vec<tree::Decorator>,
        log_decorators: Vec<tree::Decorator>,
    },
    #[serde(rename = "minecraft:lake", alias = "lake")]
    Lake {
        fluid: StateProvider,
        barrier: StateProvider,
        can_place_feature: FeaturePredicate,
        can_replace_with_air_or_fluid: FeaturePredicate,
        can_replace_with_barrier: FeaturePredicate,
    },
    #[serde(rename = "minecraft:block_pile", alias = "block_pile")]
    BlockPile { state_provider: StateProvider },
    #[serde(rename = "minecraft:bamboo", alias = "bamboo")]
    Bamboo { probability: f32 },
    #[serde(rename = "minecraft:root_system", alias = "root_system")]
    RootSystem(Box<RootSystemDefinition>),
    #[serde(rename = "minecraft:fossil", alias = "fossil")]
    Fossil {
        fossil_structures: Vec<String>,
        overlay_structures: Vec<String>,
        fossil_processors: super::jigsaw_resources::ProcessorListSource,
        overlay_processors: super::jigsaw_resources::ProcessorListSource,
        max_empty_corners_allowed: u8,
    },
    #[serde(rename = "minecraft:random_patch", alias = "random_patch")]
    RandomPatch {
        #[serde(default = "random_patch_tries")]
        tries: u8,
        #[serde(default = "random_patch_xz_spread")]
        xz_spread: u8,
        #[serde(default = "random_patch_y_spread")]
        y_spread: u8,
        feature: Box<PlacedSource>,
    },
}

const fn random_patch_tries() -> u8 {
    128
}

const fn random_patch_xz_spread() -> u8 {
    7
}

const fn random_patch_y_spread() -> u8 {
    3
}

/// `RootSystemConfiguration`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootSystemDefinition {
    pub feature: PlacedSource,
    pub required_vertical_space_for_tree: i32,
    pub root_radius: i32,
    pub root_replaceable: BlockSet,
    pub root_state_provider: StateProvider,
    pub root_placement_attempts: i32,
    pub root_column_max_height: i32,
    pub hanging_root_radius: i32,
    pub hanging_roots_vertical_span: i32,
    pub hanging_root_state_provider: StateProvider,
    pub hanging_root_placement_attempts: i32,
    pub allowed_vertical_water_for_tree: i32,
    pub allowed_tree_position: FeaturePredicate,
    #[serde(default)]
    pub level_test_distance: i32,
    #[serde(default)]
    pub max_level_deviation: i32,
}

// Minecraft's no-op codec ignores the contents of its configuration.
#[derive(Deserialize)]
pub struct EmptyFeature {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HugeMushroom {
    pub can_place_on: FeaturePredicate,
    pub cap_provider: StateProvider,
    pub stem_provider: StateProvider,
    #[serde(default = "mushroom_foliage_radius")]
    pub foliage_radius: i32,
}

/// `HugeFungusConfiguration`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HugeFungus {
    pub valid_base_block: MaterialBlock,
    pub stem_state: MaterialBlock,
    pub hat_state: MaterialBlock,
    pub decor_state: MaterialBlock,
    pub replaceable_blocks: FeaturePredicate,
    #[serde(default)]
    pub planted: bool,
}

fn mushroom_foliage_radius() -> i32 {
    2
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpringFluidState {
    pub id: String,
    #[serde(default)]
    properties: BTreeMap<String, String>,
}

impl SpringFluidState {
    pub fn legacy_block(&self) -> Result<MaterialBlock> {
        let (block, flowing) = match self.id.as_str() {
            "minecraft:empty" => ("minecraft:air", false),
            "minecraft:water" => ("minecraft:water", false),
            "minecraft:lava" => ("minecraft:lava", false),
            "minecraft:flowing_water" => ("minecraft:water", true),
            "minecraft:flowing_lava" => ("minecraft:lava", true),
            id => return Err(format!("spring_feature: fluido {id} desconocido").into()),
        };
        let mut falling = true;
        let mut level = 1;
        for (key, value) in &self.properties {
            match (key.as_str(), value.as_str()) {
                ("falling", "true" | "false") if block != "minecraft:air" => {
                    falling = value == "true";
                }
                ("level", "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8") if flowing => {
                    level = value.parse::<u8>()?;
                }
                _ => {
                    return Err(format!(
                        "spring_feature: propiedad del fluido {} inválida {key}={value}",
                        self.id,
                    )
                    .into());
                }
            }
        }
        if !flowing {
            return Ok(MaterialBlock::Name(block.to_owned()));
        }
        let legacy_level = (8 - level) + if falling { 8 } else { 0 };
        Ok(MaterialBlock::State {
            id: block.to_owned(),
            properties: BTreeMap::from([("level".to_owned(), legacy_level.to_string())]),
        })
    }
}

fn requires_block_below() -> bool {
    true
}

fn spring_rock_count() -> i32 {
    4
}

fn spring_hole_count() -> i32 {
    1
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateEntry {
    pub id: String,
    pub rotations: Option<Vec<TemplateRotation>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemplateRotation {
    None,
    #[serde(rename = "clockwise_90")]
    Clockwise90,
    #[serde(rename = "180")]
    HalfTurn,
    #[serde(rename = "counterclockwise_90")]
    CounterClockwise90,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MultifaceGrowth {
    pub block: String,
    #[serde(default = "default_growth_range")]
    pub search_range: u8,
    #[serde(default)]
    pub can_place_on_floor: bool,
    #[serde(default)]
    pub can_place_on_ceiling: bool,
    #[serde(default)]
    pub can_place_on_wall: bool,
    #[serde(default = "default_growth_chance")]
    pub chance_of_spreading: f32,
    pub can_be_placed_on: BlockSet,
}

fn default_growth_range() -> u8 {
    10
}

fn default_growth_chance() -> f32 {
    0.5
}

/// Vanilla `VegetationPatchConfiguration`, shared by the plain and waterlogged patches.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VegetationPatchConfig {
    pub replaceable: BlockSet,
    pub ground_state: StateProvider,
    pub vegetation_feature: PlacedSource,
    pub surface: VerticalSurfaceType,
    pub depth: IntProvider,
    pub extra_bottom_block_chance: f32,
    pub vertical_range: u16,
    pub vegetation_chance: f32,
    pub xz_radius: IntProvider,
    pub extra_edge_column_chance: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlacedDefinition {
    pub feature: FeatureSource,
    pub placement: Vec<Placement>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum FeatureSource {
    Named(String),
    Inline(Box<FeatureDefinition>),
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum PlacedSource {
    Named(String),
    Inline(PlacedDefinition),
}

/// A `HolderSet` of placed features: one entry or a list of them.
fn placed_set<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Vec<PlacedSource>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Set {
        Many(Vec<PlacedSource>),
        One(PlacedSource),
    }
    Ok(match Set::deserialize(deserializer)? {
        Set::Many(entries) => entries,
        Set::One(entry) => vec![entry],
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RandomFeatureEntry {
    pub feature: PlacedSource,
    pub chance: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnLayer {
    pub height: IntProvider,
    pub provider: StateProvider,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColumnDirection {
    Down,
    Up,
    North,
    South,
    West,
    East,
}

#[derive(Deserialize)]
#[serde(remote = "Self", tag = "type", deny_unknown_fields)]
pub enum StateProvider {
    #[serde(
        rename = "minecraft:simple",
        alias = "simple",
        alias = "minecraft:simple_state_provider",
        alias = "simple_state_provider"
    )]
    Simple { state: MaterialBlock },
    #[serde(
        rename = "minecraft:weighted",
        alias = "weighted",
        alias = "minecraft:weighted_state_provider",
        alias = "weighted_state_provider"
    )]
    Weighted {
        entries: Vec<Weighted<MaterialBlock>>,
    },
    #[serde(
        rename = "minecraft:rule_based",
        alias = "rule_based",
        alias = "minecraft:rule_based_state_provider",
        alias = "rule_based_state_provider"
    )]
    RuleBased {
        fallback: Option<Box<StateProvider>>,
        rules: Vec<StateRule>,
    },
    #[serde(rename = "minecraft:random_block", alias = "random_block")]
    RandomBlock { blocks: BlockSet },
    #[serde(
        rename = "minecraft:randomized_int",
        alias = "randomized_int",
        alias = "minecraft:randomized_int_state_provider",
        alias = "randomized_int_state_provider"
    )]
    RandomizedInt {
        property: String,
        source: Box<StateProvider>,
        values: IntProvider,
    },
    #[serde(
        rename = "minecraft:noise",
        alias = "noise",
        alias = "minecraft:noise_provider",
        alias = "noise_provider"
    )]
    Noise {
        seed: i64,
        noise: NoiseParameters,
        scale: f32,
        states: Vec<MaterialBlock>,
    },
    #[serde(
        rename = "minecraft:noise_threshold",
        alias = "noise_threshold",
        alias = "minecraft:noise_threshold_provider",
        alias = "noise_threshold_provider"
    )]
    NoiseThreshold {
        seed: i64,
        noise: NoiseParameters,
        scale: f32,
        threshold: f32,
        high_chance: f32,
        default_state: MaterialBlock,
        low_states: Vec<MaterialBlock>,
        high_states: Vec<MaterialBlock>,
    },
    #[serde(
        rename = "minecraft:dual_noise",
        alias = "dual_noise",
        alias = "minecraft:dual_noise_provider",
        alias = "dual_noise_provider"
    )]
    DualNoise {
        seed: i64,
        noise: NoiseParameters,
        scale: f32,
        states: Vec<MaterialBlock>,
        variety: NoiseVariety,
        slow_noise: NoiseParameters,
        slow_scale: f32,
    },
}

impl<'de> Deserialize<'de> for StateProvider {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        if let Some(name) = value.as_str() {
            // 26.3 reads a bare string as a `worldgen/block_state_provider` reference.
            static VANILLA: std::sync::LazyLock<serde_json::Map<String, serde_json::Value>> =
                std::sync::LazyLock::new(|| {
                    serde_json::from_str(include_str!("vanilla_state_providers.json"))
                        .expect("vanilla state providers are valid JSON")
                });
            let id = if name.contains(':') {
                name.to_owned()
            } else {
                format!("minecraft:{name}")
            };
            let Some(provider) = VANILLA.get(&id) else {
                return Err(serde::de::Error::custom(format!(
                    "proveedor de estados {id} fuera del contrato"
                )));
            };
            Self::deserialize(provider.clone()).map_err(serde::de::Error::custom)
        } else if value.get("type").is_some() {
            Self::deserialize(value).map_err(serde::de::Error::custom)
        } else {
            MaterialBlock::deserialize(value)
                .map(|state| Self::Simple { state })
                .map_err(serde::de::Error::custom)
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateRule {
    pub if_true: FeaturePredicate,
    pub then: StateProvider,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoiseVariety {
    pub min_inclusive: u8,
    pub max_inclusive: u8,
}

#[derive(Clone, Deserialize)]
#[serde(untagged)]
pub enum BlockSet {
    One(String),
    Many(Vec<String>),
}

/// A vanilla `Direction` by its serialized name.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FaceDirection {
    Down,
    Up,
    North,
    South,
    West,
    East,
}

#[derive(Clone, Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum FeaturePredicate {
    #[serde(rename = "minecraft:true", alias = "true")]
    True {},
    #[serde(rename = "minecraft:solid", alias = "solid")]
    Solid {
        #[serde(default)]
        offset: [i32; 3],
    },
    #[serde(rename = "minecraft:replaceable", alias = "replaceable")]
    Replaceable {
        #[serde(default)]
        offset: [i32; 3],
    },
    #[serde(rename = "minecraft:unobstructed", alias = "unobstructed")]
    Unobstructed {
        #[serde(default)]
        offset: [i32; 3],
    },
    #[serde(rename = "minecraft:has_sturdy_face", alias = "has_sturdy_face")]
    HasSturdyFace {
        #[serde(default)]
        offset: [i32; 3],
        direction: FaceDirection,
    },
    #[serde(rename = "minecraft:would_survive", alias = "would_survive")]
    WouldSurvive {
        #[serde(default)]
        offset: [i32; 3],
        state: MaterialBlock,
    },
    #[serde(
        rename = "minecraft:inside_world_bounds",
        alias = "inside_world_bounds"
    )]
    InsideWorldBounds {
        #[serde(default)]
        offset: [i32; 3],
    },
    #[serde(rename = "minecraft:matching_blocks", alias = "matching_blocks")]
    MatchingBlocks {
        #[serde(default)]
        offset: [i32; 3],
        blocks: BlockSet,
    },
    #[serde(rename = "minecraft:matching_fluids", alias = "matching_fluids")]
    MatchingFluids {
        #[serde(default)]
        offset: [i32; 3],
        fluids: BlockSet,
    },
    #[serde(rename = "minecraft:matching_block_tag", alias = "matching_block_tag")]
    MatchingBlockTag {
        #[serde(default)]
        offset: [i32; 3],
        tag: String,
    },
    #[serde(rename = "minecraft:not", alias = "not")]
    Not { predicate: Box<FeaturePredicate> },
    #[serde(rename = "minecraft:all_of", alias = "all_of")]
    AllOf { predicates: Vec<FeaturePredicate> },
    #[serde(rename = "minecraft:any_of", alias = "any_of")]
    AnyOf { predicates: Vec<FeaturePredicate> },
    #[serde(rename = "minecraft:volume_match", alias = "volume_match")]
    VolumeMatch {
        min: [i32; 3],
        max: [i32; 3],
        #[serde(rename = "match")]
        predicate: Box<FeaturePredicate>,
    },
    #[serde(rename = "pumpkin:code_predicate")]
    Code {
        predicate: String,
        #[serde(default)]
        config: serde_json::Value,
    },
}

impl BlockSet {
    fn validate(&mut self) -> Result<()> {
        match self {
            Self::One(id) if id.starts_with('#') => *id = format!("#{}", resource_id(&id[1..])?),
            Self::One(id) => *id = resource_id(id)?,
            Self::Many(ids) => {
                for id in ids {
                    *id = resource_id(id)?;
                }
            }
        }
        Ok(())
    }
}

impl FeaturePredicate {
    pub(super) fn validate(&mut self) -> Result<()> {
        let offset = match self {
            Self::True {} => return Ok(()),
            Self::Solid { offset }
            | Self::Replaceable { offset }
            | Self::Unobstructed { offset }
            | Self::HasSturdyFace { offset, .. }
            | Self::InsideWorldBounds { offset } => offset,
            Self::WouldSurvive { offset, state } => {
                resource_id(state.name())?;
                offset
            }
            Self::Not { predicate } => return predicate.validate(),
            Self::VolumeMatch {
                min,
                max,
                predicate,
            } => {
                if min.iter().zip(max.iter()).any(|(low, high)| low > high) {
                    return Err("volume_match requiere min menor o igual que max".into());
                }
                return predicate.validate();
            }
            Self::AllOf { predicates } | Self::AnyOf { predicates } => {
                for predicate in predicates {
                    predicate.validate()?;
                }
                return Ok(());
            }
            Self::MatchingBlocks { offset, blocks }
            | Self::MatchingFluids {
                offset,
                fluids: blocks,
            } => {
                blocks.validate()?;
                offset
            }
            Self::MatchingBlockTag { offset, tag } => {
                *tag = resource_id(tag.strip_prefix('#').unwrap_or(tag))?;
                offset
            }
            Self::Code { predicate, .. } => {
                *predicate = resource_id(predicate)?;
                return Ok(());
            }
        };
        if offset
            .iter()
            .any(|coordinate| !(-16..=16).contains(coordinate))
        {
            return Err("offset de bloque fuera del rango -16..=16".into());
        }
        Ok(())
    }
}

fn validate_weights(weights: impl Iterator<Item = i32>) -> Result<()> {
    let mut sum = 0i32;
    for weight in weights {
        sum = sum
            .checked_add(weight)
            .filter(|_| weight >= 0)
            .ok_or("weight negativo o suma de pesos fuera del rango de Java")?;
    }
    if sum == 0 {
        return Err("weight: se requiere una suma positiva".into());
    }
    Ok(())
}

pub(super) fn deserialize_int_provider<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<IntProvider, D::Error> {
    fn normalize(value: &mut serde_json::Value) -> Result<()> {
        match value {
            serde_json::Value::Object(fields) => {
                if fields.get("type").and_then(serde_json::Value::as_str)
                    == Some("minecraft:trapezoid")
                {
                    for (alias, canonical) in [("min", "min_inclusive"), ("max", "max_inclusive")] {
                        if let Some(bound) = fields.remove(alias)
                            && fields.insert(canonical.to_owned(), bound).is_some()
                        {
                            return Err(format!(
                                "trapezoid: límites duplicados {alias} y {canonical}"
                            )
                            .into());
                        }
                    }
                }
                for field in fields.values_mut() {
                    normalize(field)?;
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    normalize(item)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    let mut value = serde_json::Value::deserialize(deserializer)?;
    normalize(&mut value).map_err(serde::de::Error::custom)?;
    serde_json::from_value(value).map_err(serde::de::Error::custom)
}

pub(super) fn bounds(provider: &IntProvider, field: &str, min: i32, max: i32) -> Result<()> {
    match provider {
        IntProvider::Constant(_) | IntProvider::Object(NormalIntProvider::Constant(_)) => {}
        IntProvider::Object(
            NormalIntProvider::Uniform(_)
            | NormalIntProvider::BiasedToBottom(_)
            | NormalIntProvider::VeryBiasedToBottom(_),
        ) => {
            if i64::from(provider.get_max()) - i64::from(provider.get_min()) >= i64::from(i32::MAX)
            {
                return Err(format!("{field}: rango de muestreo supera el entero de Java").into());
            }
        }
        IntProvider::Object(NormalIntProvider::Clamped(clamped)) => {
            if clamped.min_inclusive > clamped.max_inclusive {
                return Err(format!("{field}: rango invertido en clamped").into());
            }
            bounds(&clamped.source, field, i32::MIN, i32::MAX)?;
        }
        IntProvider::Object(NormalIntProvider::ClampedNormal(normal)) => {
            if !(normal.mean.is_finite() && normal.deviation.is_finite()) {
                return Err(format!("{field}: media o desviación no finita").into());
            }
        }
        IntProvider::Object(NormalIntProvider::Trapezoid(trapezoid)) => {
            let span = i64::from(trapezoid.max_inclusive) - i64::from(trapezoid.min_inclusive);
            if trapezoid.min_inclusive == i32::MIN
                || span >= i64::from(i32::MAX)
                || !(0..=span).contains(&i64::from(trapezoid.plateau))
            {
                return Err(format!("{field}: rango o plateau inválido en trapezoid").into());
            }
        }
        IntProvider::Object(NormalIntProvider::WeightedList(list)) => {
            validate_weights(list.distribution.iter().map(|entry| entry.weight))?;
            for entry in &list.distribution {
                bounds(&entry.data, field, min, max)?;
            }
        }
    }
    let lower = provider.get_min();
    let upper = provider.get_max();
    if lower < min || upper > max || upper < lower {
        return Err(format!("{field}: rango fuera de {min}..={max}").into());
    }
    Ok(())
}

impl StateProvider {
    fn validate(&mut self) -> Result<()> {
        let validate_scale = |scale: f32| {
            if !scale.is_finite() || scale <= 0.0 {
                return Err("la escala de ruido debe ser positiva y finita");
            }
            Ok(())
        };
        let validate_noise =
            |noise: &NoiseParameters, scale, states: &[MaterialBlock]| -> Result<()> {
                noise.validate()?;
                validate_scale(scale)?;
                if states.is_empty() {
                    return Err("states requiere al menos un estado".into());
                }
                Ok(())
            };
        match self {
            Self::Simple { .. } => {}
            Self::RandomBlock { blocks } => blocks.validate()?,
            Self::Weighted { entries } => {
                validate_weights(entries.iter().map(|entry| entry.weight))?
            }
            Self::RuleBased { fallback, rules } => {
                for rule in rules {
                    rule.if_true.validate()?;
                    rule.then.validate()?;
                }
                if let Some(fallback) = fallback {
                    fallback.validate()?;
                }
            }
            Self::RandomizedInt {
                property,
                source,
                values,
            } => {
                if property.is_empty() {
                    return Err("randomized_int requiere una propiedad".into());
                }
                bounds(values, "randomized_int values", 0, 255)?;
                source.validate()?;
            }
            Self::Noise {
                noise,
                scale,
                states,
                ..
            } => validate_noise(noise, *scale, states)?,
            Self::NoiseThreshold {
                noise,
                scale,
                threshold,
                high_chance,
                low_states,
                high_states,
                ..
            } => {
                validate_noise(noise, *scale, low_states)?;
                if high_states.is_empty()
                    || !(-1.0..=1.0).contains(threshold)
                    || !(0.0..=1.0).contains(high_chance)
                {
                    return Err(
                        "noise_threshold fuera del contrato de umbral, probabilidad o estados"
                            .into(),
                    );
                }
            }
            Self::DualNoise {
                noise,
                scale,
                states,
                variety,
                slow_noise,
                slow_scale,
                ..
            } => {
                validate_noise(noise, *scale, states)?;
                slow_noise.validate()?;
                validate_scale(*slow_scale)?;
                if variety.min_inclusive == 0
                    || variety.max_inclusive < variety.min_inclusive
                    || variety.max_inclusive > 64
                {
                    return Err("variety debe definir un rango dentro de 1..=64".into());
                }
            }
        }
        Ok(())
    }
}

impl PlacedDefinition {
    pub(super) fn validate(&mut self) -> Result<()> {
        validate_placement(&mut self.placement)?;
        match &mut self.feature {
            FeatureSource::Named(id) => *id = resource_id(id)?,
            FeatureSource::Inline(definition) => definition.validate()?,
        }
        Ok(())
    }

    pub fn visit_references(&self, visit: &mut impl FnMut(&'static str, &str)) {
        match &self.feature {
            FeatureSource::Named(id) => visit("feature", id),
            FeatureSource::Inline(definition) => definition.visit_references(visit),
        }
    }
}

impl PlacedSource {
    fn validate(&mut self) -> Result<()> {
        match self {
            Self::Named(id) => *id = resource_id(id)?,
            Self::Inline(definition) => definition.validate()?,
        }
        Ok(())
    }

    fn visit_references(&self, visit: &mut impl FnMut(&'static str, &str)) {
        match self {
            Self::Named(id) => visit("placed_feature", id),
            Self::Inline(definition) => definition.visit_references(visit),
        }
    }
}

impl FeatureDefinition {
    pub(super) fn validate(&mut self) -> Result<()> {
        match self {
            Self::ChorusPlant {} | Self::NoOp(_) | Self::Code { .. } => {}
            Self::Repurposed { rs } => rs.validate()?,
            Self::Disk {
                state_provider,
                target,
                radius,
                half_height,
            } => {
                bounds(radius, "radius", 0, 8)?;
                if *half_height > 4 {
                    return Err("disk: half_height fuera de 0..=4".into());
                }
                state_provider.validate()?;
                target.validate()?;
            }
            Self::Geode(definition) => definition.validate()?,
            Self::HugeRedMushroom(definition) | Self::HugeBrownMushroom(definition) => {
                if !(0..=16).contains(&definition.foliage_radius) {
                    return Err("huge_mushroom: foliage_radius fuera de 0..=16".into());
                }
                definition.can_place_on.validate()?;
                definition.cap_provider.validate()?;
                definition.stem_provider.validate()?;
            }
            Self::HugeFungus(definition) => definition.replaceable_blocks.validate()?,
            Self::MultifaceGrowth(definition) => {
                definition.block = resource_id(&definition.block)?;
                definition.can_be_placed_on.validate()?;
                if !(1..=64).contains(&definition.search_range) {
                    return Err("multiface_growth: search_range fuera de 1..=64".into());
                }
                if !(0.0..=1.0).contains(&definition.chance_of_spreading) {
                    return Err("multiface_growth: chance_of_spreading fuera de 0..=1".into());
                }
            }
            Self::ReplaceBlobs { radius, .. } => bounds(radius, "radius", 0, 12)?,
            Self::ReplaceSingleBlock { targets } => {
                for target in targets {
                    target.validate()?;
                }
            }
            Self::RandomNeighborSpread {
                block,
                accepted_neighbors,
                can_replace,
                attempts,
                xz_offset,
                y_offset,
            } => {
                block.validate()?;
                accepted_neighbors.validate()?;
                can_replace.validate()?;
                bounds(attempts, "attempts", 1, 3000)?;
                bounds(xz_offset, "xz_offset", -16, 16)?;
                bounds(y_offset, "y_offset", -16, 16)?;
            }
            Self::BlockBlob { can_place_on, .. } => can_place_on.validate()?,
            Self::Delta { size, rim_size, .. } => {
                bounds(size, "size", 0, 16)?;
                bounds(rim_size, "rim_size", 0, 16)?;
            }
            Self::FallenTree {
                trunk_provider,
                log_length,
                stump_decorators,
                log_decorators,
            } => {
                trunk_provider.validate()?;
                bounds(log_length, "log_length", 0, 16)?;
                tree::validate_decorators(stump_decorators)?;
                tree::validate_decorators(log_decorators)?;
            }
            Self::BlockPile { state_provider } => state_provider.validate()?,
            Self::Lake {
                fluid,
                barrier,
                can_place_feature,
                can_replace_with_air_or_fluid,
                can_replace_with_barrier,
            } => {
                fluid.validate()?;
                barrier.validate()?;
                can_place_feature.validate()?;
                can_replace_with_air_or_fluid.validate()?;
                can_replace_with_barrier.validate()?;
            }
            Self::Bamboo { probability } if !(0.0..=1.0).contains(probability) => {
                return Err("bamboo: probability fuera de 0..=1".into());
            }
            Self::Bamboo { .. } => {}
            Self::Spring {
                state,
                valid_blocks,
                ..
            } => {
                state.id = resource_id(&state.id)?;
                state.legacy_block()?;
                valid_blocks.validate()?;
            }
            Self::Ore(definition) => definition.validate()?,
            Self::Tree(definition) => definition.validate()?,
            Self::RandomSelector { features, default } => {
                for entry in features {
                    if !(0.0..=1.0).contains(&entry.chance) {
                        return Err("random_selector: chance fuera de 0..=1".into());
                    }
                    entry.feature.validate()?;
                }
                default.validate()?;
            }
            Self::SimpleRandomSelector { features } => {
                if features.is_empty() {
                    return Err("simple_random_selector requiere al menos una decoración".into());
                }
                for entry in features {
                    entry.validate()?;
                }
            }
            Self::RandomPatch { tries, feature, .. } => {
                if *tries == 0 {
                    return Err("random_patch: tries debe ser mayor que 0".into());
                }
                feature.validate()?;
            }
            Self::Sequence { features } | Self::Overlay { features } => {
                for entry in features {
                    entry.validate()?;
                }
            }
            Self::Template { templates } => {
                validate_weights(templates.iter().map(|entry| entry.weight))?;
                for entry in templates {
                    entry.data.id = resource_id(&entry.data.id)?;
                    if entry.data.rotations.as_ref().is_some_and(Vec::is_empty) {
                        return Err("template: rotations requiere al menos una rotación".into());
                    }
                }
            }
            Self::SimpleBlock { to_place, .. } => to_place.validate()?,
            Self::BlockColumn {
                layers,
                allowed_placement,
                ..
            } => {
                allowed_placement.validate()?;
                if layers.is_empty() {
                    return Err("layers requiere al menos una capa".into());
                }
                let mut height = 0;
                for layer in layers {
                    bounds(&layer.height, "height", 0, 256)?;
                    height += layer.height.get_max();
                    if height > 256 {
                        return Err("layers supera 256 bloques de altura".into());
                    }
                    layer.provider.validate()?;
                }
            }
            Self::VegetationPatch(VegetationPatchConfig {
                replaceable,
                ground_state,
                vegetation_feature,
                depth,
                vertical_range,
                extra_bottom_block_chance,
                vegetation_chance,
                extra_edge_column_chance,
                ..
            })
            | Self::WaterloggedVegetationPatch(VegetationPatchConfig {
                replaceable,
                ground_state,
                vegetation_feature,
                depth,
                vertical_range,
                extra_bottom_block_chance,
                vegetation_chance,
                extra_edge_column_chance,
                ..
            }) => {
                for probability in [
                    extra_bottom_block_chance,
                    vegetation_chance,
                    extra_edge_column_chance,
                ] {
                    if !(0.0..=1.0).contains(probability) {
                        return Err("vegetation_patch: probabilidad fuera de 0..=1".into());
                    }
                }
                if !(1..=256).contains(vertical_range) {
                    return Err("vertical_range fuera de 1..=256".into());
                }
                replaceable.validate()?;
                ground_state.validate()?;
                bounds(depth, "depth", 1, 128)?;
                // Vanilla reads `xz_radius` with the unbounded `IntProviders.CODEC`.
                vegetation_feature.validate()?;
            }
            Self::Fossil {
                fossil_structures,
                overlay_structures,
                fossil_processors,
                overlay_processors,
                max_empty_corners_allowed,
            } => {
                // `FossilFeatureConfiguration`: equal non-empty lists and at most 7 empty corners.
                if fossil_structures.is_empty()
                    || fossil_structures.len() != overlay_structures.len()
                    || *max_empty_corners_allowed > 7
                {
                    return Err(
                        "fossil: listas de estructuras o esquinas fuera del contrato".into(),
                    );
                }
                for id in fossil_structures
                    .iter_mut()
                    .chain(overlay_structures.iter_mut())
                {
                    *id = resource_id(id)?;
                }
                for processors in [fossil_processors, overlay_processors] {
                    match processors {
                        super::jigsaw_resources::ProcessorListSource::Named(name) => {
                            *name = resource_id(name)?;
                        }
                        // shortcut: fossils take named lists, as vanilla and Trek do; inline lists
                        // need the host's processor compiler to borrow its input.
                        super::jigsaw_resources::ProcessorListSource::Inline(_) => {
                            return Err(
                                "fossil: lista de procesadores en línea fuera del contrato".into(),
                            );
                        }
                    }
                }
            }
            Self::RootSystem(root) => {
                // The ranges of vanilla `RootSystemConfiguration.CODEC`.
                for (name, value, min, max) in [
                    (
                        "required_vertical_space_for_tree",
                        root.required_vertical_space_for_tree,
                        1,
                        64,
                    ),
                    ("root_radius", root.root_radius, 1, 64),
                    (
                        "root_placement_attempts",
                        root.root_placement_attempts,
                        1,
                        256,
                    ),
                    (
                        "root_column_max_height",
                        root.root_column_max_height,
                        1,
                        4096,
                    ),
                    ("hanging_root_radius", root.hanging_root_radius, 1, 64),
                    (
                        "hanging_roots_vertical_span",
                        root.hanging_roots_vertical_span,
                        0,
                        16,
                    ),
                    (
                        "hanging_root_placement_attempts",
                        root.hanging_root_placement_attempts,
                        1,
                        256,
                    ),
                    (
                        "allowed_vertical_water_for_tree",
                        root.allowed_vertical_water_for_tree,
                        1,
                        64,
                    ),
                ] {
                    if !(min..=max).contains(&value) {
                        return Err(format!("root_system: {name} fuera de {min}..={max}").into());
                    }
                }
                // shortcut: the engine has no level test, as in every vanilla root system.
                if root.level_test_distance != 0 || root.max_level_deviation != 0 {
                    return Err("root_system: la prueba de nivel requiere 0".into());
                }
                root.root_replaceable.validate()?;
                root.root_state_provider.validate()?;
                root.hanging_root_state_provider.validate()?;
                root.allowed_tree_position.validate()?;
                root.feature.validate()?;
            }
        }
        Ok(())
    }

    pub fn visit_references(&self, visit: &mut impl FnMut(&'static str, &str)) {
        match self {
            Self::Repurposed { rs } => rs.visit_references(visit),
            Self::VegetationPatch(patch) | Self::WaterloggedVegetationPatch(patch) => {
                patch.vegetation_feature.visit_references(visit);
            }
            Self::RootSystem(root) => root.feature.visit_references(visit),
            Self::Fossil {
                fossil_structures,
                overlay_structures,
                fossil_processors,
                overlay_processors,
                ..
            } => {
                for id in fossil_structures.iter().chain(overlay_structures) {
                    visit("structure_template", id);
                }
                for processors in [fossil_processors, overlay_processors] {
                    if let super::jigsaw_resources::ProcessorListSource::Named(name) = processors {
                        visit("processor_list", name);
                    }
                }
            }
            Self::RandomSelector { features, default } => {
                for entry in features {
                    entry.feature.visit_references(visit);
                }
                default.visit_references(visit);
            }
            Self::SimpleRandomSelector { features }
            | Self::Sequence { features }
            | Self::Overlay { features } => {
                for entry in features {
                    entry.visit_references(visit);
                }
            }
            Self::RandomPatch { feature, .. } => {
                feature.visit_references(visit);
            }
            Self::Template { templates } => {
                for entry in templates {
                    visit("structure_template", &entry.data.id);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_the_vanilla_rooted_azalea_root_system() {
        let mut root = serde_json::from_value::<FeatureDefinition>(json!({
            "type": "minecraft:root_system",
            "allowed_tree_position": {"type": "minecraft:matching_block_tag", "offset": [0, -1, 0],
                "tag": "minecraft:azalea_grows_on"},
            "allowed_vertical_water_for_tree": 2, "feature": "minecraft:fancy_oak",
            "hanging_root_placement_attempts": 20, "hanging_root_radius": 3,
            "hanging_root_state_provider": {"id": "minecraft:hanging_roots",
                "properties": {"waterlogged": "false"}},
            "hanging_roots_vertical_span": 2, "level_test_distance": 0,
            "max_level_deviation": 0, "required_vertical_space_for_tree": 3,
            "root_column_max_height": 100, "root_placement_attempts": 20, "root_radius": 3,
            "root_replaceable": "#minecraft:azalea_root_replaceable",
            "root_state_provider": {"id": "minecraft:rooted_dirt"}
        }))
        .unwrap();
        root.validate().unwrap();
        let FeatureDefinition::RootSystem(definition) = &mut root else {
            panic!("root_system")
        };
        definition.max_level_deviation = 1;
        assert!(root.validate().is_err());
    }

    #[test]
    fn reads_better_trees_sequences_and_named_providers() {
        // Better Trees 2.0.0: a one-entry sequence holder set and a volume_match filter.
        let mut sequence = serde_json::from_value::<FeatureDefinition>(json!({
            "type": "minecraft:sequence",
            "features": {"feature": {"type": "minecraft:simple_block",
                "to_place": "minecraft:podzol_beneath_tree"},
                "placement": [{"type": "minecraft:block_predicate_filter", "predicate": {
                    "type": "minecraft:volume_match", "min": [0, 0, 0], "max": [0, 5, 0],
                    "match": {"type": "minecraft:matching_block_tag",
                        "tag": "minecraft:replaceable_by_trees"}}}]}
        }))
        .unwrap();
        sequence.validate().unwrap();
        let FeatureDefinition::Sequence { features } = &sequence else {
            panic!("sequence")
        };
        assert_eq!(features.len(), 1);
        let random = serde_json::from_value::<StateProvider>(json!({
            "type": "minecraft:random_block",
            "blocks": ["minecraft:red_mushroom", "minecraft:brown_mushroom"]
        }))
        .unwrap();
        assert!(matches!(random, StateProvider::RandomBlock { .. }));
        assert!(serde_json::from_value::<StateProvider>(json!("minecraft:stone")).is_err());
        let mut inverted = serde_json::from_value::<FeaturePredicate>(json!({
            "type": "minecraft:volume_match", "min": [0, 1, 0], "max": [0, 0, 0],
            "match": {"type": "minecraft:true"}
        }))
        .unwrap();
        assert!(inverted.validate().is_err());
    }

    #[test]
    fn validates_unobstructed_generation_predicates_with_offsets() {
        let mut predicate =
            serde_json::from_value::<FeaturePredicate>(json!({"type":"minecraft:unobstructed"}))
                .unwrap();
        predicate.validate().unwrap();
        let mut out_of_range = serde_json::from_value::<FeaturePredicate>(json!({
            "type": "minecraft:unobstructed", "offset": [0, -17, 0]
        }))
        .unwrap();
        assert!(out_of_range.validate().is_err());
    }

    #[test]
    fn validates_clamped_normal_placement_offsets() {
        let mut json = json!({
            "type": "minecraft:clamped_normal", "mean": 0, "deviation": 3,
            "min_inclusive": -10, "max_inclusive": 10
        });
        let provider = deserialize_int_provider(json.clone()).unwrap();
        bounds(&provider, "x", -16, 16).unwrap();
        json["min_inclusive"] = json!(11);
        let provider = deserialize_int_provider(json).unwrap();
        assert!(bounds(&provider, "x", -16, 16).is_err());
    }

    #[test]
    fn reads_huge_mushrooms_with_pack_blocks_and_defaults() {
        let mut definition = json!({
            "type": "minecraft:huge_red_mushroom",
            "can_place_on": {"type": "minecraft:matching_block_tag", "tag": "minecraft:substrate_overworld"},
            "cap_provider": {"id": "example:glowing_cap"},
            "stem_provider": {"id": "minecraft:mushroom_stem", "properties": {"up": "false"}}
        });
        let mut feature = serde_json::from_value::<FeatureDefinition>(definition.clone()).unwrap();
        feature.validate().unwrap();
        let FeatureDefinition::HugeRedMushroom(red) = feature else {
            panic!("expected a red mushroom");
        };
        assert_eq!(red.foliage_radius, 2);

        definition["type"] = json!("minecraft:huge_brown_mushroom");
        definition["foliage_radius"] = json!(4);
        let mut brown = serde_json::from_value::<FeatureDefinition>(definition).unwrap();
        brown.validate().unwrap();
        let FeatureDefinition::HugeBrownMushroom(brown) = brown else {
            panic!("expected a brown mushroom");
        };
        assert_eq!(brown.foliage_radius, 4);
    }

    #[test]
    fn reads_disk_providers_and_enforces_the_java_radius() {
        let mut json = json!({
            "type": "minecraft:disk",
            "state_provider": {"id": "minecraft:water"},
            "target": {"type": "minecraft:matching_blocks", "blocks": ["sand", "stone"]},
            "radius": {"type": "minecraft:constant", "value": 8},
            "half_height": 4
        });
        let mut feature = serde_json::from_value::<FeatureDefinition>(json.clone()).unwrap();
        feature.validate().unwrap();
        json["radius"]["value"] = json!(9);
        let mut feature = serde_json::from_value::<FeatureDefinition>(json).unwrap();
        assert!(
            feature
                .validate()
                .unwrap_err()
                .to_string()
                .starts_with("radius:")
        );
    }

    #[test]
    fn accepts_the_original_lava_spring_fluid_state() {
        let mut feature: FeatureDefinition = serde_json::from_value(json!({
            "type":"minecraft:spring_feature",
            "rock_count":5, "hole_count":0, "requires_block_below":false,
            "valid_blocks":["minecraft:netherrack"],
            "state":{"id":"minecraft:lava","properties":{"falling":"true"}}
        }))
        .unwrap();
        feature.validate().unwrap();
        let FeatureDefinition::Spring { state, .. } = feature else {
            panic!("expected a spring");
        };
        assert!(
            matches!(state.legacy_block().unwrap(), MaterialBlock::Name(id) if id == "minecraft:lava")
        );
    }

    #[test]
    fn resolves_falling_flowing_water_and_rejects_a_block_state_property() {
        let definition = |properties| {
            serde_json::from_value::<FeatureDefinition>(json!({
                "type":"minecraft:spring_feature", "valid_blocks":"#minecraft:base_stone_overworld",
                "state":{"id":"flowing_water","properties":properties}
            }))
            .unwrap()
        };
        let mut feature = definition(json!({"falling":"true", "level":"3"}));
        feature.validate().unwrap();
        let FeatureDefinition::Spring {
            state,
            requires_block_below,
            rock_count,
            hole_count,
            ..
        } = feature
        else {
            panic!("expected a spring");
        };
        assert!(requires_block_below);
        assert_eq!((rock_count, hole_count), (4, 1));
        let MaterialBlock::State { id, properties } = state.legacy_block().unwrap() else {
            panic!("expected a flowing water block state");
        };
        assert_eq!(id, "minecraft:water");
        assert_eq!(properties["level"], "13");
        let mut invalid = definition(json!({"waterlogged":"true"}));
        assert!(
            invalid
                .validate()
                .unwrap_err()
                .to_string()
                .contains("waterlogged=true")
        );
    }

    #[test]
    fn validates_neighbor_spread_with_minecraft_trapezoid_offsets() {
        let original = json!({
            "type":"minecraft:random_neighbor_spread", "block":{"id":"minecraft:glowstone"},
            "accepted_neighbors":"minecraft:glowstone",
            "can_replace":{"type":"minecraft:matching_block_tag","tag":"minecraft:air"},
            "attempts":1500,
            "xz_offset":{"type":"minecraft:trapezoid","min":-7,"max":7,"plateau":0},
            "y_offset":{"type":"minecraft:uniform","min_inclusive":-11,"max_inclusive":0}
        });
        let check = |json| -> Result<()> {
            let mut feature: FeatureDefinition = serde_json::from_value(json)?;
            feature.validate()
        };
        check(original.clone()).unwrap();
        let mut bad = original.clone();
        bad["xz_offset"]["plateau"] = json!(15);
        assert!(check(bad).unwrap_err().to_string().contains("plateau"));
        for attempts in [0, 3001] {
            let mut bad = original.clone();
            bad["attempts"] = json!(attempts);
            assert!(check(bad).unwrap_err().to_string().contains("attempts"));
        }
    }

    #[test]
    fn reads_weighted_template_references_and_rejects_invalid_selection() {
        let input = json!({
            "type": "minecraft:template",
            "templates": [
                {"weight": 2, "data": {"id": "example:spikes/main"}},
                {"weight": 1, "data": {"id": "other", "rotations": ["none", "clockwise_90", "180", "counterclockwise_90"]}}
            ]
        });
        let mut feature: FeatureDefinition = serde_json::from_value(input.clone()).unwrap();
        feature.validate().unwrap();
        let mut refs = Vec::new();
        feature.visit_references(&mut |registry, id| refs.push((registry, id.to_owned())));
        assert_eq!(
            refs,
            [
                ("structure_template", "example:spikes/main".to_owned()),
                ("structure_template", "minecraft:other".to_owned()),
            ]
        );
        let mut invalid = input.clone();
        invalid["templates"][0]["data"]["rotations"] = json!([]);
        let mut feature: FeatureDefinition = serde_json::from_value(invalid).unwrap();
        assert!(
            feature
                .validate()
                .unwrap_err()
                .to_string()
                .contains("rotations")
        );
        let mut invalid = input;
        invalid["templates"][0]["weight"] = json!(i32::MAX);
        let mut feature: FeatureDefinition = serde_json::from_value(invalid).unwrap();
        assert!(
            feature
                .validate()
                .unwrap_err()
                .to_string()
                .contains("weight")
        );
    }

    #[test]
    fn reads_replaceable_and_world_bounds_with_clamped_offsets() {
        let mut input = json!({
            "feature":{"type":"minecraft:no_op"},
            "placement":[
                {"type":"minecraft:block_predicate_filter","predicate":{"type":"minecraft:all_of",
                    "predicates":[{"type":"minecraft:replaceable"},
                        {"type":"minecraft:inside_world_bounds","offset":[0,16,0]}]}},
                {"type":"minecraft:offset","x":0,"z":0,"y":{"type":"minecraft:clamped",
                    "min_inclusive":0,"max_inclusive":16,
                    "source":{"type":"minecraft:uniform","min_inclusive":-5,"max_inclusive":16}}}
            ]
        });
        let mut placed: PlacedDefinition = serde_json::from_value(input.clone()).unwrap();
        placed.validate().unwrap();
        input["placement"][1]["y"]["source"]["min_inclusive"] = json!(i32::MIN);
        let mut placed: PlacedDefinition = serde_json::from_value(input).unwrap();
        assert!(placed.validate().unwrap_err().to_string().contains("rango"));
    }

    #[test]
    fn validates_survival_states_and_offsets() {
        for mut predicate in [
            json!({"type":"minecraft:would_survive","state":"minecraft:cherry_sapling"}),
            json!({
                "type":"would_survive","state":{"id":"cherry_sapling","properties":{"stage":"1"}},
                "offset":[-16,0,16]
            }),
        ] {
            serde_json::from_value::<FeaturePredicate>(predicate.clone())
                .unwrap()
                .validate()
                .unwrap();
            predicate["offset"] = json!([0, 17, 0]);
            let error = serde_json::from_value::<FeaturePredicate>(predicate)
                .unwrap()
                .validate()
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                "offset de bloque fuera del rango -16..=16"
            );
        }
        let mut invalid: FeaturePredicate = serde_json::from_value(json!({
            "type":"minecraft:would_survive","state":"Minecraft:INVALID"
        }))
        .unwrap();
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn validates_signed_noise_counts_and_their_candidate_limits() {
        let placed = |ratio| {
            serde_json::from_value::<PlacedDefinition>(json!({
                "feature":"minecraft:no_op",
                "placement":[{"type":"minecraft:count","count":250},{"type":"minecraft:count","count":2},
                    {"type":"minecraft:noise_based_count","noise_to_count_ratio":ratio,
                     "noise_factor":226,"noise_offset":0.25}]
            })).unwrap()
        };
        placed(-10).validate().unwrap();
        assert!(
            placed(100000)
                .validate()
                .unwrap_err()
                .to_string()
                .contains("candidatos")
        );
    }

    #[test]
    fn visits_references_to_named_vegetation_placements() {
        let mut feature: FeatureDefinition = serde_json::from_value(json!({
            "type":"minecraft:vegetation_patch","surface":"floor","depth":1,"vertical_range":1,
            "extra_bottom_block_chance":0,"extra_edge_column_chance":0,"vegetation_chance":1,
            "xz_radius":0,"replaceable":"#nullscape:coral",
            "ground_state":{"type":"minecraft:simple","state":{"id":"minecraft:dead_fire_coral_block"}},
            "vegetation_feature":"nullscape:shadow/bone_tree"
        })).unwrap();
        feature.validate().unwrap();
        let mut refs = Vec::new();
        feature.visit_references(&mut |registry, id| refs.push((registry, id.to_owned())));
        assert_eq!(
            refs,
            [("placed_feature", "nullscape:shadow/bone_tree".to_owned())]
        );
    }

    #[test]
    fn validates_nested_randomized_integer_provider_and_filtered_counts() {
        let mut input = json!({
            "feature":{"type":"minecraft:simple_block","to_place":{"type":"minecraft:randomized_int",
                "property":"age","source":{"id":"minecraft:twisting_vines","properties":{"age":"0"}},
                "values":{"type":"minecraft:uniform","min_inclusive":17,"max_inclusive":25}}},
            "placement":[{"type":"minecraft:count","count":256},{"type":"minecraft:count","count":15},
                {"type":"minecraft:block_predicate_filter","predicate":{"type":"minecraft:all_of","predicates":[
                    {"type":"minecraft:matching_block_tag","tag":"air"},
                    {"type":"minecraft:matching_blocks","blocks":["warped_wart_block"],"offset":[0,-1,0]}
                ]}},
                {"type":"minecraft:count","count":64}]
        });
        let mut placed: PlacedDefinition = serde_json::from_value(input.clone()).unwrap();
        placed.validate().unwrap();
        input["feature"]["to_place"]["values"]["min_inclusive"] = json!(-1);
        let mut placed: PlacedDefinition = serde_json::from_value(input).unwrap();
        assert!(
            placed
                .validate()
                .unwrap_err()
                .to_string()
                .contains("values")
        );
    }

    #[test]
    fn reads_abbreviated_states_in_nested_features() {
        let mut definition: FeatureDefinition = serde_json::from_value(json!({
            "type":"minecraft:random_selector","features":[],
            "default":{"placement":[],"feature":{"type":"minecraft:simple_block",
                "to_place":{"id":"minecraft:sculk_sensor","properties":{"waterlogged":"false"}}}}
        }))
        .unwrap();
        definition.validate().unwrap();
    }

    #[test]
    fn reads_multiface_growth_with_stacked_counts_and_scan() {
        let mut input = json!({
            "feature":{"type":"minecraft:multiface_growth","block":"minecraft:sculk_vein",
                "can_be_placed_on":["minecraft:sculk","minecraft:end_stone","minecraft:warped_wart_block"],
                "can_place_on_ceiling":true,"can_place_on_floor":true,"can_place_on_wall":true,
                "chance_of_spreading":1.0,"search_range":20},
            "placement":[{"type":"minecraft:count","count":256},{"type":"minecraft:count","count":20},
                {"type":"minecraft:environment_scan","direction_of_search":"down","max_steps":32,
                    "target_condition":{"type":"minecraft:solid"}},
                {"type":"minecraft:offset","x":0,"y":1,"z":0}]
        });
        let mut placed: PlacedDefinition = serde_json::from_value(input.clone()).unwrap();
        placed.validate().unwrap();
        input["placement"][1]["count"] = json!(256);
        input["placement"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"minecraft:count","count":5}));
        let mut placed: PlacedDefinition = serde_json::from_value(input).unwrap();
        assert!(
            placed
                .validate()
                .unwrap_err()
                .to_string()
                .contains("candidatos")
        );
    }

    #[test]
    fn reads_radius_of_a_block_replacement_blob() {
        let mut input = json!({
            "type": "minecraft:netherrack_replace_blobs",
            "target": {"id": "minecraft:blackstone"},
            "state": {"id": "minecraft:glowstone"},
            "radius": 0
        });
        let mut feature: FeatureDefinition = serde_json::from_value(input.clone()).unwrap();
        feature.validate().unwrap();
        input["radius"] = json!(13);
        let mut feature: FeatureDefinition = serde_json::from_value(input).unwrap();
        assert!(
            feature
                .validate()
                .unwrap_err()
                .to_string()
                .contains("radius")
        );
    }

    #[test]
    fn reads_ore_with_random_block_targets_and_validates_probability() {
        let mut input = json!({
            "type": "minecraft:ore", "size": 39, "discard_chance_on_air_exposure": 0.0,
            "targets": [{
                "target": {"predicate_type": "minecraft:random_block_match",
                    "block": "minecraft:end_stone", "probability": 0.15},
                "state": {"id": "minecraft:blackstone"}
            }]
        });
        let mut ore: FeatureDefinition = serde_json::from_value(input.clone()).unwrap();
        ore.validate().unwrap();
        input["targets"][0]["target"]["probability"] = json!(1.01);
        let mut ore: FeatureDefinition = serde_json::from_value(input).unwrap();
        let error = ore.validate().unwrap_err();
        assert!(error.to_string().contains("probability"), "{error}");
    }

    #[test]
    fn reads_single_block_replacement_inside_a_selector() {
        let mut input = json!({
            "type": "minecraft:random_selector",
            "features": [{
                "chance": 0.05,
                "feature": {
                    "feature": {
                        "type": "minecraft:replace_single_block",
                        "targets": [{
                            "target": {"predicate_type": "minecraft:random_block_match",
                                "block": "blackstone", "probability": 1.0},
                            "state": {"id": "minecraft:glowstone"}
                        }]
                    },
                    "placement": [{"type": "minecraft:offset", "x": 0, "z": 0, "y": 1}]
                }
            }],
            "default": {"feature": {"type": "minecraft:no_op"}, "placement": []}
        });
        let mut feature: FeatureDefinition = serde_json::from_value(input.clone()).unwrap();
        feature.validate().unwrap();
        input["features"][0]["feature"]["feature"]["targets"][0]["target"]["probability"] =
            json!(1.01);
        let mut feature: FeatureDefinition = serde_json::from_value(input).unwrap();
        let error = feature.validate().unwrap_err();
        assert!(error.to_string().contains("probability"), "{error}");
    }

    #[test]
    fn reads_trees_inside_selectors_and_validates_trunk_height() {
        let input = json!({
            "type": "minecraft:random_selector",
            "features": [{
                "chance": 0.055,
                "feature": {
                    "placement": [],
                    "feature": {
                        "type": "minecraft:tree", "ignore_vines": false, "decorators": [],
                        "minimum_size": {"type": "minecraft:two_layers_feature_size"},
                        "trunk_placer": {"type": "minecraft:straight_trunk_placer",
                            "base_height": 4, "height_rand_a": 0, "height_rand_b": 0},
                        "foliage_placer": {"type": "minecraft:bush_foliage_placer",
                            "radius": {"type": "minecraft:uniform", "min_inclusive": 0, "max_inclusive": 0},
                            "offset": 0, "height": 6},
                        "below_trunk_provider": {"type": "minecraft:rule_based", "rules": [{
                            "if_true": {"type": "minecraft:not", "predicate": {
                                "type": "minecraft:matching_block_tag",
                                "tag": "minecraft:cannot_replace_below_tree_trunk"
                            }},
                            "then": {"type": "minecraft:simple", "state": "minecraft:glowstone"}
                        }]},
                        "trunk_provider": {"type": "minecraft:simple", "state": "minecraft:glowstone"},
                        "foliage_provider": {"type": "minecraft:simple", "state": "minecraft:blackstone"}
                    }
                }
            }],
            "default": {"placement": [], "feature": {"type": "minecraft:no_op", "size": 55}}
        });
        let mut definition: FeatureDefinition = serde_json::from_value(input.clone()).unwrap();
        definition.validate().unwrap();
        let mut invalid = input;
        invalid["features"][0]["feature"]["feature"]["trunk_placer"]["base_height"] = json!(33);
        let mut definition: FeatureDefinition = serde_json::from_value(invalid).unwrap();
        let error = definition.validate().unwrap_err();
        assert!(error.to_string().contains("base_height"), "{error}");
    }

    #[test]
    fn reads_geode_with_fractional_crack_offset_and_biased_distribution() {
        let provider = json!({"type":"minecraft:simple", "state":"minecraft:end_stone"});
        let mut input = json!({
            "type":"minecraft:geode",
            "blocks":{
                "filling_provider":provider, "inner_layer_provider":provider,
                "alternate_inner_layer_provider":provider, "middle_layer_provider":provider,
                "outer_layer_provider":provider, "inner_placements":["minecraft:end_stone"],
                "cannot_replace":"#minecraft:geode_cannot_replace", "invalid_blocks":["minecraft:bedrock"]
            },
            "layers":{"filling":1,"inner_layer":1.5,"middle_layer":2,"outer_layer":2.75},
            "crack":{"generate_crack_chance":0.625,"base_crack_size":1.4,"crack_point_offset":1.05},
            "distribution_points":{"type":"minecraft:biased_to_bottom","min_inclusive":3,"max_inclusive":4},
            "min_gen_offset":-16,"max_gen_offset":16,"invalid_blocks_threshold":25
        });
        let mut feature: FeatureDefinition = serde_json::from_value(input.clone()).unwrap();
        assert!(feature.validate().is_ok());
        // Trek B0.6.2.1 uses -20..=20; vanilla reads plain ints.
        input["min_gen_offset"] = json!(-20);
        input["max_gen_offset"] = json!(20);
        let mut feature: FeatureDefinition = serde_json::from_value(input.clone()).unwrap();
        assert!(feature.validate().is_ok());
        input["max_gen_offset"] = json!(65);
        let mut feature: FeatureDefinition = serde_json::from_value(input).unwrap();
        let error = feature.validate().unwrap_err();
        assert!(error.to_string().contains("max_gen_offset"), "{error}");
    }
}
