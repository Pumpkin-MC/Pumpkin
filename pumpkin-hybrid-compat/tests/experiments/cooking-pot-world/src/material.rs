use pumpkin_data::{
    Block, BlockState, biome_registry,
    chunk::DoublePerlinNoiseParameters,
    material_rule::{
        AboveYMaterialCondition, BadLandsMaterialRule, BiomeMaterialCondition, BlockMaterialRule,
        ConditionMaterialRule, DynamicOreVeinMaterialRule, HoleMaterialCondition,
        MaterialCondition, MaterialRule, NoiseThresholdMaterialCondition, NotMaterialCondition,
        SequenceMaterialRule, StoneDepthMaterialCondition, VerticalGradientMaterialCondition,
        WaterMaterialCondition,
    },
};
use pumpkin_hybrid_compat::{
    Result,
    worldgen::{
        CompiledMaterial, MaterialBlock, MaterialCondition as Condition, MaterialRule as Rule,
        SurfaceType,
    },
};
use pumpkin_util::math::vertical_surface_type::VerticalSurfaceType;
use pumpkin_world::generation::generator::SurfaceRules;
use std::collections::BTreeMap;

pub(super) fn lower(
    material: CompiledMaterial<usize>,
    parameters: &BTreeMap<&str, DoublePerlinNoiseParameters>,
    overrides: &BTreeMap<&str, SurfaceRules<'static>>,
) -> Result<SurfaceRules<'static>> {
    match material {
        CompiledMaterial::Builtin(name) => overrides
            .get(name.strip_prefix("minecraft:").unwrap_or(&name))
            .copied()
            .or_else(|| MaterialRule::from_name(&name).map(SurfaceRules::Single))
            .ok_or_else(|| format!("regla de material desconocida {name}").into()),
        CompiledMaterial::Custom(rule) => Ok(SurfaceRules::Single(Box::leak(Box::new(
            lower_rule(rule, parameters)?,
        )))),
    }
}

pub(super) fn lower_replacements(
    replacements: BTreeMap<String, Rule<usize>>,
    parameters: &BTreeMap<&str, DoublePerlinNoiseParameters>,
) -> Result<BTreeMap<&'static str, SurfaceRules<'static>>> {
    let mut atoms = Vec::new();
    for (id, replacement) in replacements {
        let original = MaterialRule::from_name(&id)
            .and_then(bedrock_gradient)
            .ok_or_else(|| format!("{id}: no se reconoce la regla de material del motor"))?;
        let replacement: &'static MaterialRule =
            Box::leak(Box::new(lower_rule(replacement, parameters)?));
        atoms.push((original, replacement));
    }
    let mut rules = BTreeMap::new();
    for name in [
        "overworld",
        "amplified",
        "large_biomes",
        "nether",
        "overworld_caves",
    ] {
        let Some(MaterialRule::Sequence(base)) = MaterialRule::from_name(name) else {
            return Err(format!("{name}: se requiere una secuencia de material vanilla").into());
        };
        let mut changed = false;
        let sequence: Vec<_> = base
            .sequence
            .iter()
            .map(|rule| {
                if let Some(gradient) = bedrock_gradient(rule)
                    && let Some((_, replacement)) = atoms
                        .iter()
                        .find(|(original, _)| same_gradient(*original, gradient))
                {
                    changed = true;
                    return *replacement;
                }
                rule
            })
            .collect();
        if changed {
            rules.insert(name, SurfaceRules::Sequence(sequence.leak()));
        }
    }
    Ok(rules)
}

fn bedrock_gradient(rule: &MaterialRule) -> Option<(&VerticalGradientMaterialCondition, bool)> {
    let MaterialRule::Condition(rule) = rule else {
        return None;
    };
    if !matches!(rule.then_run, MaterialRule::Block(block) if block.result_state.id == Block::BEDROCK.default_state.id)
    {
        return None;
    }
    match &rule.if_true {
        MaterialCondition::VerticalGradient(gradient) => Some((gradient, false)),
        MaterialCondition::Not(not) => match not.invert {
            MaterialCondition::VerticalGradient(gradient) => Some((gradient, true)),
            _ => None,
        },
        _ => None,
    }
}

fn same_gradient(
    (left, negate_left): (&VerticalGradientMaterialCondition, bool),
    (right, negate_right): (&VerticalGradientMaterialCondition, bool),
) -> bool {
    negate_left == negate_right
        && left.random_lo == right.random_lo
        && left.random_hi == right.random_hi
        && left.true_at_and_below == right.true_at_and_below
        && left.false_at_and_above == right.false_at_and_above
}

fn lower_rule(
    rule: Rule<usize>,
    parameters: &BTreeMap<&str, DoublePerlinNoiseParameters>,
) -> Result<MaterialRule> {
    Ok(match rule {
        Rule::Badlands => MaterialRule::Badlands(BadLandsMaterialRule),
        Rule::Block(block) => MaterialRule::Block(BlockMaterialRule {
            result_state: block_state(block)?,
        }),
        Rule::Sequence(rules) => MaterialRule::Sequence(SequenceMaterialRule {
            sequence: rules
                .into_iter()
                .map(|rule| lower_rule(rule, parameters))
                .collect::<Result<Vec<_>>>()?
                .leak(),
        }),
        Rule::Condition(condition, then_run) => MaterialRule::Condition(ConditionMaterialRule {
            if_true: lower_condition(condition, parameters)?,
            then_run: Box::leak(Box::new(lower_rule(*then_run, parameters)?)),
        }),
        Rule::OreVein(rule) => MaterialRule::DynamicOreVein(DynamicOreVeinMaterialRule {
            ore_block: block_state(rule.ore_block)?,
            raw_ore_block: block_state(rule.raw_ore_block)?,
            filler_block: block_state(rule.filler_block)?,
            raw_ore_chance: rule.raw_ore_chance,
            density: rule.density,
            richness: rule.richness,
            filler_gap: rule.filler_gap,
        }),
    })
}

fn biome(id: &str) -> Result<&'static pumpkin_data::biome::Biome> {
    biome_registry::by_name(id).ok_or_else(|| format!("bioma de material desconocido {id}").into())
}

fn lower_condition(
    condition: Condition,
    parameters: &BTreeMap<&str, DoublePerlinNoiseParameters>,
) -> Result<MaterialCondition> {
    Ok(match condition {
        Condition::Not { invert } => MaterialCondition::Not(NotMaterialCondition {
            invert: Box::leak(Box::new(lower_condition(*invert, parameters)?)),
        }),
        Condition::VerticalGradient {
            random_name,
            true_at_and_below,
            false_at_and_above,
        } => {
            let hash = md5::compute(random_name.as_bytes());
            let random_lo = u64::from_be_bytes(hash[0..8].try_into().expect("MD5 first half"));
            // Legacy random sources seed from the name's Java hash, not from the MD5 halves.
            pumpkin_data::material_seeds::register(random_lo, &random_name);
            MaterialCondition::VerticalGradient(VerticalGradientMaterialCondition {
                random_lo,
                random_hi: u64::from_be_bytes(hash[8..16].try_into().expect("MD5 second half")),
                true_at_and_below: true_at_and_below.into(),
                false_at_and_above: false_at_and_above.into(),
            })
        }
        Condition::Biome { biome_is } => MaterialCondition::Biome(BiomeMaterialCondition {
            biome_is: biome_is
                .iter()
                .flat_map(|id| match id.strip_prefix('#') {
                    // A tag expands to its members, vanilla and mod additions alike.
                    Some(tag) => pumpkin_data::tag::get_tag_values(
                        pumpkin_data::tag::RegistryKey::WorldgenBiome,
                        tag,
                    )
                    .map_or_else(
                        || vec![Err(format!("etiqueta de biomas desconocida {id}").into())],
                        |names| names.iter().map(|name| biome(name)).collect(),
                    ),
                    None => vec![biome(id)],
                })
                .collect::<Result<Vec<_>>>()?
                .leak(),
        }),
        Condition::NoiseThreshold {
            noise,
            min_threshold,
            max_threshold,
            is_3d,
        } => {
            let threshold = NoiseThresholdMaterialCondition {
                noise: super::density::noise_parameters(&noise, parameters).ok_or_else(|| {
                    format!("parámetros de ruido desconocidos {noise} en la condición de material")
                })?,
                min_threshold,
                max_threshold,
            };
            if is_3d {
                MaterialCondition::NoiseThreshold3d(threshold)
            } else {
                MaterialCondition::NoiseThreshold(threshold)
            }
        }
        Condition::YAbove {
            anchor,
            surface_depth_multiplier,
            add_stone_depth,
        } => MaterialCondition::YAbove(AboveYMaterialCondition {
            anchor: anchor.into(),
            surface_depth_multiplier,
            add_stone_depth,
        }),
        Condition::Hole {} => MaterialCondition::Hole(HoleMaterialCondition),
        Condition::Water {
            offset,
            surface_depth_multiplier,
            add_stone_depth,
        } => MaterialCondition::Water(WaterMaterialCondition {
            offset,
            surface_depth_multiplier,
            add_stone_depth,
        }),
        Condition::StoneDepth {
            offset,
            add_surface_depth,
            secondary_depth_range,
            surface_type,
        } => MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
            offset: i32::from(offset),
            add_surface_depth,
            secondary_depth_range: i32::from(secondary_depth_range),
            surface_type: match surface_type {
                SurfaceType::Floor => VerticalSurfaceType::Floor,
                SurfaceType::Ceiling => VerticalSurfaceType::Ceiling,
            },
        }),
    })
}

/// Resolves a block id across 26.3 and 1.21.1 vanilla renames (e.g. `minecraft:chain` ->
/// `minecraft:iron_chain`).
pub(super) fn block_by_name(name: &str) -> Option<&'static Block> {
    Block::from_name(name).or_else(|| {
        matches!(name, "minecraft:chain" | "chain")
            .then(|| Block::from_name("iron_chain"))
            .flatten()
    })
}

pub(super) fn block_state(source: MaterialBlock) -> Result<&'static BlockState> {
    let (name, properties) = match source {
        MaterialBlock::Name(name) => (name, BTreeMap::new()),
        MaterialBlock::State { id, properties } => (id, properties),
    };
    let block =
        block_by_name(&name).ok_or_else(|| format!("bloque de material desconocido {name}"))?;
    if properties.is_empty() {
        return Ok(block.default_state);
    }
    let text = |state: &BlockState| -> Vec<(&'static str, &'static str)> {
        block
            .properties(state.id)
            .map(|values| {
                values
                    .to_props()
                    .into_iter()
                    .map(|value| (value.key_str(), value.value_str()))
                    .collect()
            })
            .unwrap_or_default()
    };
    // Properties the state leaves out keep the block's defaults, as `StateDefinition`'s codec
    // gives each missing property; values are compared as text, since a key such as `type`
    // names several property enums.
    // A key the block does not have is ignored and a value it cannot take keeps the default,
    // as each property's `fieldOf(name).orElseGet(default)`.
    let mut wanted: Vec<(&str, &str)> = text(block.default_state);
    for (key, value) in &properties {
        let valid = block
            .states
            .iter()
            .any(|state| text(state).iter().any(|(k, v)| k == key && v == value));
        if let Some(slot) = wanted.iter_mut().find(|(known, _)| known == key)
            && valid
        {
            slot.1 = value.as_str();
        }
    }
    block
        .states
        .iter()
        .find(|state| text(state) == wanted)
        .ok_or_else(|| format!("{name}: propiedades de material fuera del estado del bloque").into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::Property;

    #[test]
    fn resolves_a_non_default_material_state_and_defaults_unknown_values() {
        let state = |axis: &str| MaterialBlock::State {
            id: "minecraft:basalt".into(),
            properties: [("axis".into(), axis.into())].into(),
        };
        let horizontal = block_state(state("x")).unwrap();
        assert_ne!(horizontal.id, Block::BASALT.default_state.id);
        let properties = Block::BASALT.properties(horizontal.id).unwrap().to_props();
        assert!(properties.contains(&Property::from_str_pair("axis", "x").unwrap()));
        // A value the property cannot take keeps its default, and an unknown key is ignored.
        assert_eq!(block_state(state("diagonal")).unwrap().id, Block::BASALT.default_state.id);
        let ice = block_state(MaterialBlock::State {
            id: "minecraft:blue_ice".into(),
            properties: [("snowy".into(), "false".into())].into(),
        })
        .unwrap();
        assert_eq!(ice.id, Block::BLUE_ICE.default_state.id);
        // `none` also spells a redstone side; vanilla resolves it on the wall's own property.
        let wall = block_state(MaterialBlock::State {
            id: "minecraft:cobblestone_wall".into(),
            properties: [("east", "low"), ("south", "none"), ("up", "true")]
                .map(|(key, value)| (key.into(), value.into()))
                .into(),
        })
        .unwrap();
        let properties = Block::COBBLESTONE_WALL
            .properties(wall.id)
            .unwrap()
            .to_props();
        assert!(properties.contains(&Property::from_str_pair("east", "low").unwrap()));
    }
}
