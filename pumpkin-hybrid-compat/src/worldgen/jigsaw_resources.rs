use serde::Deserialize;

use super::{MaterialBlock, density::resource_id, jigsaw_structure::LiquidSettings};
use crate::Result;

#[derive(Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct FabricProcessorList {
    pub processors: Vec<FabricProcessor>,
}

impl<'de> Deserialize<'de> for FabricProcessorList {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let mut value = serde_json::Value::deserialize(deserializer)?;
        super::repurposed_processors::wrap(&mut value);
        if value.is_array() {
            Vec::deserialize(value).map(|processors| Self { processors })
        } else {
            Self::deserialize(value)
        }
        .map_err(serde::de::Error::custom)
    }
}

pub enum ProcessorListSource {
    Named(String),
    Inline(FabricProcessorList),
}

impl<'de> Deserialize<'de> for ProcessorListSource {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        match serde_json::Value::deserialize(deserializer)? {
            serde_json::Value::String(name) => Ok(Self::Named(name)),
            value => serde_json::from_value(value)
                .map(Self::Inline)
                .map_err(serde::de::Error::custom),
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "processor_type", deny_unknown_fields)]
pub enum FabricProcessor {
    #[serde(rename = "minecraft:rule", alias = "rule")]
    Rule {
        rules: Vec<ProcessorRule>,
        #[serde(rename = "name")]
        _name: Option<String>,
    },
    #[serde(rename = "minecraft:gravity", alias = "gravity")]
    Gravity {
        #[serde(default = "world_surface_wg")]
        heightmap: String,
        #[serde(default)]
        offset: i32,
    },
    #[serde(rename = "minecraft:block_rot", alias = "block_rot")]
    BlockRot {
        integrity: f32,
        rottable_blocks: Option<BlockList>,
    },
    #[serde(rename = "minecraft:block_age", alias = "block_age")]
    BlockAge { mossiness: f32 },
    #[serde(rename = "minecraft:block_ignore", alias = "block_ignore")]
    BlockIgnore { blocks: Vec<MaterialBlock> },
    #[serde(rename = "minecraft:protected_blocks", alias = "protected_blocks")]
    ProtectedBlocks { value: String },
    #[serde(rename = "minecraft:blackstone_replace", alias = "blackstone_replace")]
    BlackstoneReplace {},
    #[serde(rename = "minecraft:jigsaw_replacement", alias = "jigsaw_replacement")]
    JigsawReplacement {},
    #[serde(
        rename = "minecraft:lava_submerged_block",
        alias = "lava_submerged_block"
    )]
    LavaSubmergedBlock {},
    #[serde(rename = "minecraft:capped", alias = "capped")]
    Capped {
        limit: pumpkin_util::math::int_provider::IntProvider,
        delegate: Box<FabricProcessor>,
    },
    #[serde(rename = "minecraft:nop", alias = "nop")]
    Nop {},
    /// Formations' processors, which run before vanilla's over the whole template.
    #[serde(rename = "formations:biome_replacements")]
    FormationsBiomeReplacements {},
    #[serde(rename = "formations:block_age")]
    FormationsBlockAge {
        #[serde(default = "formations_mossy")]
        mossy_chance: f32,
        #[serde(default = "formations_degradation")]
        degradation_chance: f32,
        #[serde(default = "formations_disintegration")]
        disintegration_chance: f32,
    },
    #[serde(rename = "formations:random_bed_color")]
    FormationsBedColor {},
    #[serde(rename = "formations:random_plant_growth")]
    FormationsPlantGrowth {
        #[serde(default, rename = "minGrowth")]
        min_growth: f32,
        #[serde(default = "one_float", rename = "maxGrowth")]
        max_growth: f32,
    },
    #[serde(rename = "formations:fill_chiseled_bookshelves")]
    FormationsBookshelves {
        #[serde(default = "formations_book_chance", rename = "slotFillChance")]
        slot_fill_chance: f32,
        levels: Option<i32>,
        min_levels: Option<i32>,
        max_levels: Option<i32>,
        #[serde(default = "yes")]
        allow_curses: bool,
    },
    #[serde(rename = "formations:fill_brewing_stands")]
    FormationsBrewingStands {
        #[serde(default = "formations_potion_chance", rename = "slotFillChance")]
        slot_fill_chance: f32,
        /// Read by the codec, unused by the processor.
        #[serde(default = "formations_blaze_powder", rename = "maxBlazePowder")]
        max_blaze_powder: i32,
    },
    /// One of Repurposed Structures' processors, which the list reader wraps.
    #[serde(rename = "repurposed_structures:any")]
    Repurposed {
        rs: super::repurposed_processors::RepurposedProcessor,
    },
    #[serde(rename = "formations:respawn_anchor_charges")]
    FormationsRespawnAnchors {
        #[serde(default, rename = "minCharges")]
        min_charges: i32,
        #[serde(default = "formations_charges", rename = "maxCharges")]
        max_charges: i32,
    },
    #[serde(rename = "pumpkin:code_processor")]
    Code {
        processor: String,
        #[serde(default)]
        config: serde_json::Value,
    },
}

const fn formations_mossy() -> f32 {
    0.3
}
const fn formations_degradation() -> f32 {
    0.15
}
const fn formations_disintegration() -> f32 {
    0.05
}
const fn one_float() -> f32 {
    1.0
}
const fn formations_book_chance() -> f32 {
    0.4
}
const fn formations_potion_chance() -> f32 {
    0.5
}
const fn formations_blaze_powder() -> i32 {
    16
}
const fn formations_charges() -> i32 {
    4
}
const fn yes() -> bool {
    true
}

/// A block `HolderSet`: a `#tag`, one block or a list of blocks.
#[derive(Deserialize)]
#[serde(untagged)]
pub enum BlockList {
    One(String),
    Many(Vec<String>),
}

fn world_surface_wg() -> String {
    "WORLD_SURFACE_WG".into()
}

const HEIGHTMAPS: [&str; 6] = [
    "WORLD_SURFACE_WG",
    "WORLD_SURFACE",
    "OCEAN_FLOOR_WG",
    "OCEAN_FLOOR",
    "MOTION_BLOCKING",
    "MOTION_BLOCKING_NO_LEAVES",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessorRule {
    pub input_predicate: ProcessorPredicate,
    pub location_predicate: ProcessorPredicate,
    #[serde(default)]
    pub position_predicate: PositionPredicate,
    pub output_state: MaterialBlock,
    pub block_entity_modifier: Option<BlockEntityModifier>,
    /// The pre-1.20 field, which the 26.3 codec ignores like any unknown field.
    #[serde(rename = "output_nbt")]
    _output_nbt: Option<serde_json::Value>,
}

/// `RuleBlockEntityModifier`: what a rule does to the placed block entity's data.
#[derive(Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum BlockEntityModifier {
    #[serde(rename = "minecraft:passthrough", alias = "passthrough")]
    Passthrough {},
    #[serde(rename = "minecraft:clear", alias = "clear")]
    Clear {},
    #[serde(rename = "minecraft:append_static", alias = "append_static")]
    AppendStatic {
        data: serde_json::Map<String, serde_json::Value>,
    },
    #[serde(rename = "minecraft:append_loot", alias = "append_loot")]
    AppendLoot { loot_table: String },
}

/// `PosRuleTest`: a chance that grows linearly with the distance from the structure start.
#[derive(Deserialize, Default)]
#[serde(tag = "predicate_type", deny_unknown_fields)]
pub enum PositionPredicate {
    #[default]
    #[serde(rename = "minecraft:always_true", alias = "always_true")]
    AlwaysTrue,
    #[serde(rename = "minecraft:linear_pos", alias = "linear_pos")]
    LinearPos {
        #[serde(default)]
        min_chance: f32,
        #[serde(default)]
        max_chance: f32,
        #[serde(default)]
        min_dist: i32,
        #[serde(default)]
        max_dist: i32,
    },
    #[serde(
        rename = "minecraft:axis_aligned_linear_pos",
        alias = "axis_aligned_linear_pos"
    )]
    AxisAlignedLinearPos {
        #[serde(default = "axis_y")]
        axis: String,
        #[serde(default)]
        min_chance: f32,
        #[serde(default)]
        max_chance: f32,
        #[serde(default)]
        min_dist: i32,
        #[serde(default)]
        max_dist: i32,
    },
    /// Repurposed Structures' distance along an axis from the template's origin.
    #[serde(rename = "repurposed_structures:piece_origin_axis_aligned_linear_pos_rule_test")]
    PieceOriginAxisAlignedLinearPos {
        #[serde(default = "axis_y")]
        axis: String,
        #[serde(default)]
        min_chance: f32,
        #[serde(default)]
        max_chance: f32,
        #[serde(default)]
        min_dist: i32,
        #[serde(default)]
        max_dist: i32,
    },
    #[serde(rename = "repurposed_structures:y_value_pos_rule_test")]
    YValue { min_y_value: i32, max_y_value: i32 },
}

fn axis_y() -> String {
    "y".into()
}

#[derive(Deserialize)]
#[serde(tag = "predicate_type", deny_unknown_fields)]
pub enum ProcessorPredicate {
    #[serde(rename = "minecraft:always_true", alias = "always_true")]
    AlwaysTrue {},
    /// Repurposed Structures' `MatterPhaseRuleTest`.
    #[serde(rename = "repurposed_structures:matter_phase_rule_test")]
    MatterPhase {
        phase_to_test_for: String,
        #[serde(default)]
        invert_condition: bool,
    },
    #[serde(rename = "minecraft:block_match", alias = "block_match")]
    BlockMatch { block: String },
    #[serde(rename = "minecraft:random_block_match", alias = "random_block_match")]
    RandomBlockMatch { block: String, probability: f32 },
    #[serde(rename = "minecraft:height_match", alias = "height_match")]
    HeightMatch {
        min_inclusive: i32,
        max_inclusive: i32,
    },
    #[serde(rename = "minecraft:tag_match", alias = "tag_match")]
    TagMatch { tag: String },
    #[serde(rename = "minecraft:blockstate_match", alias = "blockstate_match")]
    BlockStateMatch { block_state: MaterialBlock },
    #[serde(
        rename = "minecraft:random_blockstate_match",
        alias = "random_blockstate_match"
    )]
    RandomBlockStateMatch {
        block_state: MaterialBlock,
        probability: f32,
    },
}

impl FabricProcessorList {
    pub(super) fn validate(&mut self) -> Result<()> {
        for processor in &mut self.processors {
            processor.validate()?;
        }
        Ok(())
    }
}

impl FabricProcessor {
    pub(super) fn validate(&mut self) -> Result<()> {
        let tag_id = |tag: &mut String| -> Result<()> {
            let id = resource_id(tag.strip_prefix('#').unwrap_or(tag))?;
            *tag = format!("#{id}");
            Ok(())
        };
        let chance = |value: f32| (0.0..=1.0).contains(&value);
        match self {
            Self::FormationsBiomeReplacements {} | Self::FormationsBedColor {} => return Ok(()),
            Self::Repurposed { rs } => return rs.validate(),
            Self::FormationsBlockAge {
                mossy_chance,
                degradation_chance,
                disintegration_chance,
            } => {
                return [*mossy_chance, *degradation_chance, *disintegration_chance]
                    .into_iter()
                    .all(chance)
                    .then_some(())
                    .ok_or_else(|| "formations:block_age: probabilidad fuera de 0..=1".into());
            }
            Self::FormationsPlantGrowth {
                min_growth,
                max_growth,
            } => {
                return (chance(*min_growth) && chance(*max_growth))
                    .then_some(())
                    .ok_or_else(|| "formations:random_plant_growth: fuera de 0..=1".into());
            }
            Self::FormationsBookshelves {
                slot_fill_chance,
                levels,
                min_levels,
                max_levels,
                ..
            } => {
                let range = |value: &Option<i32>| value.is_none_or(|v| (1..=1000).contains(&v));
                return (chance(*slot_fill_chance)
                    && range(levels)
                    && range(min_levels)
                    && range(max_levels))
                .then_some(())
                .ok_or_else(|| "formations:fill_chiseled_bookshelves: fuera del codec".into());
            }
            Self::FormationsBrewingStands {
                slot_fill_chance,
                max_blaze_powder,
            } => {
                return (chance(*slot_fill_chance) && (0..=64).contains(max_blaze_powder))
                    .then_some(())
                    .ok_or_else(|| "formations:fill_brewing_stands: fuera del codec".into());
            }
            Self::FormationsRespawnAnchors {
                min_charges,
                max_charges,
            } => {
                // As the codec's `validate`: maxCharges - minCharges may still be 0, which
                // makes the processor's `nextInt(0)` throw; Formations then keeps the anchor.
                return ((0..=4).contains(min_charges)
                    && (0..=4).contains(max_charges)
                    && min_charges <= max_charges)
                    .then_some(())
                    .ok_or_else(|| "formations:respawn_anchor_charges: fuera del codec".into());
            }
            Self::Rule { rules, .. } => {
                for rule in rules {
                    rule.input_predicate.validate()?;
                    rule.location_predicate.validate()?;
                    if let Some(BlockEntityModifier::AppendLoot { loot_table }) =
                        &mut rule.block_entity_modifier
                    {
                        *loot_table = resource_id(loot_table)?;
                    }
                    let distances = match &rule.position_predicate {
                        PositionPredicate::AlwaysTrue => None,
                        PositionPredicate::LinearPos {
                            min_dist, max_dist, ..
                        } => Some((*min_dist, *max_dist)),
                        PositionPredicate::AxisAlignedLinearPos {
                            axis,
                            min_dist,
                            max_dist,
                            ..
                        } => {
                            if !matches!(axis.as_str(), "x" | "y" | "z") {
                                return Err(format!("axis_aligned_linear_pos: eje {axis}").into());
                            }
                            Some((*min_dist, *max_dist))
                        }
                        PositionPredicate::PieceOriginAxisAlignedLinearPos {
                            axis,
                            min_dist,
                            max_dist,
                            ..
                        } => {
                            // Its constructor refuses an empty range.
                            if !matches!(axis.as_str(), "x" | "y" | "z") || min_dist >= max_dist {
                                return Err("piece_origin_axis_aligned_linear_pos: eje o rango inválido".into());
                            }
                            None
                        }
                        PositionPredicate::YValue {
                            min_y_value,
                            max_y_value,
                        } => Some((*min_y_value, *max_y_value)),
                    };
                    if distances.is_some_and(|(min, max)| min > max) {
                        return Err("linear_pos: min_dist mayor que max_dist".into());
                    }
                }
            }
            Self::Gravity { heightmap, .. } => {
                if !HEIGHTMAPS.contains(&heightmap.as_str()) {
                    return Err(format!("gravity: heightmap {heightmap} desconocido").into());
                }
            }
            Self::BlockRot {
                integrity,
                rottable_blocks,
            } => {
                if !(0.0..=1.0).contains(integrity) {
                    return Err("block_rot: integrity fuera de 0..=1".into());
                }
                match rottable_blocks {
                    Some(BlockList::One(id)) if id.starts_with('#') => tag_id(id)?,
                    Some(BlockList::One(id)) => *id = resource_id(id)?,
                    Some(BlockList::Many(ids)) => {
                        for id in ids {
                            *id = resource_id(id)?;
                        }
                    }
                    None => {}
                }
            }
            Self::BlockAge { mossiness } => {
                if !(0.0..=1.0).contains(mossiness) {
                    return Err("block_age: mossiness fuera de 0..=1".into());
                }
            }
            Self::BlockIgnore { blocks } => {
                for block in blocks {
                    resource_id(block.name())?;
                }
            }
            Self::ProtectedBlocks { value } => tag_id(value)?,
            Self::Capped { limit, delegate } => {
                // `CappedProcessor`: an `IntProvider` limit within 1..=4096.
                if limit.get_min() < 1 || limit.get_max() > 4096 {
                    return Err("capped: limit fuera de 1..=4096".into());
                }
                delegate.validate()?;
            }
            Self::BlackstoneReplace {}
            | Self::JigsawReplacement {}
            | Self::LavaSubmergedBlock {}
            | Self::Nop {} => {}
            Self::Code { processor, .. } => {
                *processor = resource_id(processor)?;
            }
        }
        Ok(())
    }
}

impl ProcessorPredicate {
    fn validate(&mut self) -> Result<()> {
        match self {
            Self::AlwaysTrue {} | Self::HeightMatch { .. } => {}
            Self::MatterPhase {
                phase_to_test_for, ..
            } => {
                if !matches!(
                    phase_to_test_for.as_str(),
                    "SOLID" | "LIQUID" | "AIR" | "AIR_RAIL_OR_CHAIN" | "LIQUID_RAIL_OR_CHAIN"
                ) {
                    return Err(format!("matter_phase_rule_test: fase {phase_to_test_for}").into());
                }
            }
            Self::BlockMatch { block } => *block = resource_id(block)?,
            Self::RandomBlockMatch { block, probability } => {
                if !(0.0..=1.0).contains(probability) {
                    return Err("rule: probability fuera de 0..=1".into());
                }
                *block = resource_id(block)?;
            }
            Self::TagMatch { tag } => *tag = resource_id(tag.strip_prefix('#').unwrap_or(tag))?,
            Self::BlockStateMatch { block_state } => {
                resource_id(block_state.name())?;
            }
            Self::RandomBlockStateMatch {
                block_state,
                probability,
            } => {
                if !(0.0..=1.0).contains(probability) {
                    return Err("rule: probability fuera de 0..=1".into());
                }
                resource_id(block_state.name())?;
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FabricTemplatePool {
    #[serde(rename = "name")]
    _name: Option<String>,
    pub fallback: String,
    pub elements: Vec<WeightedPoolElement>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WeightedPoolElement {
    pub weight: u32,
    pub element: PoolElement,
}

#[derive(Deserialize)]
#[serde(tag = "element_type", deny_unknown_fields)]
pub enum PoolElement {
    #[serde(rename = "minecraft:empty_pool_element", alias = "empty_pool_element")]
    Empty {
        #[serde(rename = "projection")]
        _projection: Option<Projection>,
    },
    #[serde(
        rename = "minecraft:single_pool_element",
        alias = "single_pool_element"
    )]
    Single(TemplateElement),
    /// Formations' `FormationsSinglePoolElement`: a single element with its own
    /// `ground_level`; `validate` turns it into `Single`.
    #[serde(rename = "formations:single_pool_element")]
    FormationsSingle(FormationsElement),
    #[serde(
        rename = "minecraft:legacy_single_pool_element",
        alias = "legacy_single_pool_element"
    )]
    LegacySingle(TemplateElement),
    /// Repurposed Structures' `LegacyOceanBottomSinglePoolElement`: a single element that skips
    /// air as a legacy one does, which its jigsaw manager places on the ocean floor.
    #[serde(rename = "repurposed_structures:legacy_ocean_bottom_single_pool_element")]
    LegacyOceanBottom(TemplateElement),
    /// `ListPoolElement`: every element placed together with the list's projection.
    #[serde(rename = "minecraft:list_pool_element", alias = "list_pool_element")]
    List {
        elements: Vec<PoolElement>,
        projection: Projection,
    },
    /// `FeaturePoolElement`: a placed feature at the element position. Inline placed
    /// features are hoisted into the jar's placed features at load, leaving a name.
    #[serde(
        rename = "minecraft:feature_pool_element",
        alias = "feature_pool_element"
    )]
    Feature {
        feature: serde_json::Value,
        projection: Projection,
    },
}

impl PoolElement {
    fn validate(&mut self) -> Result<()> {
        if let Self::FormationsSingle(element) = self {
            let FormationsElement {
                projection,
                location,
                processors,
                ground_level,
            } = std::mem::replace(
                element,
                FormationsElement {
                    projection: Projection::Rigid,
                    location: String::new(),
                    processors: ProcessorListSource::Named(String::new()),
                    ground_level: 0,
                },
            );
            *self = Self::Single(TemplateElement {
                projection,
                location,
                processors,
                override_liquid_settings: None,
                ground_level: Some(ground_level),
            });
        }
        match self {
            Self::Empty { .. } | Self::FormationsSingle(_) => {}
            Self::Single(element) | Self::LegacySingle(element) | Self::LegacyOceanBottom(element) => {
                element.location = resource_id(&element.location)?;
                match &mut element.processors {
                    ProcessorListSource::Named(name) => *name = resource_id(name)?,
                    ProcessorListSource::Inline(list) => list.validate()?,
                }
            }
            Self::List { elements, .. } => {
                for element in elements {
                    element.validate()?;
                }
            }
            Self::Feature { feature, .. } => match feature {
                serde_json::Value::String(name) => *name = resource_id(name)?,
                serde_json::Value::Object(_) => {}
                _ => return Err("feature_pool_element requiere una placed_feature".into()),
            },
        }
        Ok(())
    }

    fn visit_references(&self, visit: &mut impl FnMut(&'static str, &str)) {
        match self {
            Self::Empty { .. } | Self::FormationsSingle(_) => {}
            Self::Single(element) | Self::LegacySingle(element) | Self::LegacyOceanBottom(element) => {
                visit("structure_template", &element.location);
                if let ProcessorListSource::Named(name) = &element.processors {
                    visit("processor_list", name);
                }
            }
            Self::List { elements, .. } => {
                for element in elements {
                    element.visit_references(visit);
                }
            }
            Self::Feature { feature, .. } => {
                if let Some(name) = feature.as_str() {
                    visit("placed_feature", name);
                }
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateElement {
    pub projection: Projection,
    pub location: String,
    pub processors: ProcessorListSource,
    pub override_liquid_settings: Option<LiquidSettings>,
    /// `getGroundLevelDelta` of a Formations element; vanilla's single elements give 1.
    #[serde(skip)]
    pub ground_level: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormationsElement {
    pub projection: Projection,
    pub location: String,
    pub processors: ProcessorListSource,
    #[serde(default = "one")]
    pub ground_level: u32,
}

const fn one() -> u32 {
    1
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Projection {
    Rigid,
    TerrainMatching,
}

/// Repurposed Structures' `StructurePoolMixin` raises every pool's weight limit to 5000.
static RAISED_WEIGHTS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Applies the mods of the `mods` folder at `folder` to the pool codec.
pub fn configure_pools(folder: &std::path::Path) {
    let raised = crate::jar_reader::fabric_mod_ids(folder).contains("repurposed_structures");
    RAISED_WEIGHTS.store(raised, std::sync::atomic::Ordering::Relaxed);
}

impl FabricTemplatePool {
    pub(super) fn validate(&mut self) -> Result<()> {
        self.fallback = resource_id(&self.fallback)?;
        let mut total = 0u64;
        let limit = if RAISED_WEIGHTS.load(std::sync::atomic::Ordering::Relaxed) { 5000 } else { 150 };
        for weighted in &mut self.elements {
            if !(1..=limit).contains(&weighted.weight) {
                return Err(format!("template_pool: weight fuera de 1..={limit}").into());
            }
            total += u64::from(weighted.weight);
            weighted.element.validate()?;
        }
        if total > i32::MAX as u64 {
            return Err("template_pool: suma de pesos fuera del rango de Java".into());
        }
        Ok(())
    }

    pub fn visit_references(&self, visit: &mut impl FnMut(&'static str, &str)) {
        visit("template_pool", &self.fallback);
        for weighted in &self.elements {
            weighted.element.visit_references(visit);
        }
    }
}

impl FabricTemplatePool {
    /// Takes every inline placed feature out of `feature_pool_element`s, replacing it
    /// with `name_of(index)`, and returns the definitions in order.
    pub fn take_inline_features(
        &mut self,
        mut name_of: impl FnMut(usize) -> String,
    ) -> Vec<(String, serde_json::Value)> {
        fn walk(
            element: &mut PoolElement,
            name_of: &mut impl FnMut(usize) -> String,
            out: &mut Vec<(String, serde_json::Value)>,
        ) {
            match element {
                PoolElement::List { elements, .. } => {
                    elements
                        .iter_mut()
                        .for_each(|element| walk(element, name_of, out));
                }
                PoolElement::Feature { feature, .. } if feature.is_object() => {
                    let name = name_of(out.len());
                    let inline =
                        std::mem::replace(feature, serde_json::Value::String(name.clone()));
                    out.push((name, inline));
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for entry in &mut self.elements {
            walk(&mut entry.element, &mut name_of, &mut out);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_formations_element_is_a_single_element_with_its_ground_level() {
        let mut pool: FabricTemplatePool = serde_json::from_value(json!({
            "fallback": "minecraft:empty",
            "elements": [
                {"weight": 1, "element": {"element_type": "formations:single_pool_element",
                    "location": "example:hut", "projection": "rigid", "ground_level": 4,
                    "processors": "minecraft:empty"}},
                {"weight": 2, "element": {"element_type": "formations:single_pool_element",
                    "location": "example:well", "projection": "rigid",
                    "processors": "minecraft:empty"}}
            ]
        }))
        .unwrap();
        pool.validate().unwrap();
        let levels: Vec<_> = pool
            .elements
            .iter()
            .map(|entry| match &entry.element {
                PoolElement::Single(element) => element.ground_level,
                _ => panic!("validate turns it into a single element"),
            })
            .collect();
        assert_eq!(
            levels,
            [Some(4), Some(1)],
            "Formations defaults ground_level to 1"
        );
    }

    #[test]
    fn reads_processor_types_without_a_namespace() {
        // Vanilla reads these types as identifiers, so the `minecraft:` namespace is optional.
        let list: FabricProcessorList = serde_json::from_str(r#"{"processors":[{
            "processor_type":"rule","rules":[{
              "input_predicate":{"predicate_type":"blockstate_match","block_state":"minecraft:stone"},
              "location_predicate":{"predicate_type":"always_true"},
              "output_state":"minecraft:mossy_cobblestone"}]}]}"#)
        .unwrap();
        assert_eq!(list.processors.len(), 1);
    }

    #[test]
    fn reads_gravity_and_height_match_from_aria_level_7_7() {
        let mut list = serde_json::from_value::<FabricProcessorList>(json!([
            {"processor_type":"minecraft:gravity","heightmap":"OCEAN_FLOOR","offset":0},
            {"processor_type":"minecraft:gravity"},
            {"processor_type":"minecraft:rule","rules":[{
                "location_predicate":{"predicate_type":"minecraft:always_true"},
                "input_predicate":{"predicate_type":"minecraft:height_match","min_inclusive":1000,"max_inclusive":1088},
                "output_state":"minecraft:air"
            }]}
        ]))
        .unwrap();
        list.validate().unwrap();
        assert!(matches!(
            &list.processors[1],
            FabricProcessor::Gravity { heightmap, offset: 0 } if heightmap == "WORLD_SURFACE_WG"
        ));
        let mut bad = serde_json::from_value::<FabricProcessorList>(
            json!([{"processor_type":"minecraft:gravity","heightmap":"SURFACE"}]),
        )
        .unwrap();
        assert!(bad.validate().is_err());
    }

    #[test]
    fn reads_inline_processor_lists_in_both_fabric_forms() {
        for processors in [
            json!([]),
            json!({"processors":[{
                "processor_type":"minecraft:rule",
                "rules":[{
                    "input_predicate":{"predicate_type":"minecraft:block_match","block":"gold_block"},
                    "location_predicate":{"predicate_type":"minecraft:always_true"},
                    "output_state":{"id":"minecraft:diamond_block"}
                }]
            }]}),
        ] {
            let mut pool = serde_json::from_value::<FabricTemplatePool>(json!({
                "fallback":"minecraft:empty",
                "elements":[{"weight":1,"element":{
                    "element_type":"minecraft:single_pool_element",
                    "location":"example:piece","projection":"rigid","processors":processors
                }}]
            }))
            .unwrap();
            pool.validate().unwrap();
            let mut processor_refs = Vec::new();
            pool.visit_references(&mut |kind, id| {
                if kind == "processor_list" {
                    processor_refs.push(id.to_owned());
                }
            });
            assert!(processor_refs.is_empty());
        }
    }

    #[test]
    fn reads_vanilla_list_pool_elements_recursively() {
        // The tower entry of vanilla 26.3 `pillager_outpost/towers`.
        let mut pool = serde_json::from_value::<FabricTemplatePool>(json!({
            "fallback": "minecraft:empty",
            "elements": [{"weight": 1, "element": {
                "element_type": "minecraft:list_pool_element",
                "projection": "rigid",
                "elements": [
                    {"element_type": "minecraft:legacy_single_pool_element",
                     "location": "pillager_outpost/watchtower", "processors": "outpost_rot",
                     "projection": "rigid"},
                    {"element_type": "minecraft:legacy_single_pool_element",
                     "location": "pillager_outpost/watchtower_overgrown",
                     "processors": {"processors": []}, "projection": "rigid"}
                ]
            }}]
        }))
        .unwrap();
        pool.validate().unwrap();
        let mut seen = Vec::new();
        pool.visit_references(&mut |kind, id| seen.push(format!("{kind} {id}")));
        assert_eq!(
            seen,
            [
                "template_pool minecraft:empty",
                "structure_template minecraft:pillager_outpost/watchtower",
                "processor_list minecraft:outpost_rot",
                "structure_template minecraft:pillager_outpost/watchtower_overgrown",
            ]
        );
    }

    #[test]
    fn reads_liquid_overrides_for_both_single_pool_elements() {
        for kind in [
            "minecraft:single_pool_element",
            "minecraft:legacy_single_pool_element",
        ] {
            let mut pool = json!({
                "fallback": "minecraft:empty",
                "elements": [{"weight": 1, "element": {
                    "element_type": kind,
                    "location": "example:slab",
                    "projection": "rigid",
                    "processors": "minecraft:empty"
                }}]
            });
            let element = &mut pool["elements"][0]["element"];
            for setting in ["apply_waterlogging", "ignore_waterlogging"] {
                let mut with_setting = element.clone();
                with_setting["override_liquid_settings"] = json!(setting);
                let _ = serde_json::from_value::<PoolElement>(with_setting).unwrap();
            }
            element["override_liquid_settings"] = json!("unknown");
            assert!(serde_json::from_value::<FabricTemplatePool>(pool).is_err());
        }
    }
}
