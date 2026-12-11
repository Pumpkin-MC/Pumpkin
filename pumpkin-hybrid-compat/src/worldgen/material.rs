use super::{NoiseParameters, VerticalAnchor, density::resource_id};
use crate::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const NATIVE_RULES: &[&str] = &[
    "minecraft:overworld",
    "minecraft:amplified",
    "minecraft:large_biomes",
    "minecraft:nether",
    "minecraft:end",
    "minecraft:bedrock_floor",
    "minecraft:bedrock_roof",
    "minecraft:overworld_caves",
    "minecraft:overworld_floating_islands",
];

fn builtin_ore_vein(id: &str) -> Option<Value> {
    let (ore, raw, filler, density) = match id {
        "minecraft:overworld/copper_ore_vein" => (
            "minecraft:copper_ore",
            "minecraft:raw_copper_block",
            "minecraft:granite",
            "minecraft:overworld/ore_vein/copper_density",
        ),
        "minecraft:overworld/iron_ore_vein" => (
            "minecraft:deepslate_iron_ore",
            "minecraft:raw_iron_block",
            "minecraft:tuff",
            "minecraft:overworld/ore_vein/iron_density",
        ),
        _ => return None,
    };
    Some(serde_json::json!({
        "type":"minecraft:ore_vein", "ore_block":ore, "raw_ore_block":raw, "filler_block":filler,
        "raw_ore_chance":0.02, "density":density, "richness":"minecraft:overworld/ore_vein/richness",
        "filler_gap":"minecraft:overworld/ore_vein/gap",
    }))
}

fn builtin_material_rule(id: &str) -> Option<Value> {
    let sequence = match id {
        "minecraft:overworld/gravel_or_stone_if_ceiling" => vec![
            serde_json::json!({"type":"minecraft:condition","if_true":"minecraft:on_ceiling",
                "then_run":{"type":"minecraft:block","result_state":"minecraft:stone"}}),
            serde_json::json!({"type":"minecraft:block","result_state":"minecraft:gravel"}),
        ],
        "minecraft:overworld/sulfur_cave_bands" => [
            (
                f64::from(-0.4_f32),
                f64::from(-0.1_f32),
                "minecraft:cinnabar",
            ),
            (0.0, f64::from(0.4_f32), "minecraft:sulfur"),
            (f64::from(0.4_f32), f64::MAX, "minecraft:cinnabar"),
        ]
        .into_iter()
        .map(|(min, max, block)| {
            serde_json::json!({"type":"minecraft:condition",
            "if_true":{"type":"minecraft:noise_threshold","noise":"minecraft:sulfur_cave_gradient",
                "min_threshold":min,"max_threshold":max,"is_3d":true},
            "then_run":{"type":"minecraft:block","result_state":block}})
        })
        .collect(),
        _ => return builtin_ore_vein(id),
    };
    Some(serde_json::json!({"type":"minecraft:sequence","sequence":sequence}))
}

fn builtin_material_condition(id: &str) -> Option<MaterialCondition> {
    use MaterialCondition::{StoneDepth, Water};
    use SurfaceType::{Ceiling, Floor};

    let (surface_type, add_surface_depth, secondary_depth_range) = match id {
        "minecraft:on_floor" => (Floor, false, 0),
        "minecraft:on_ceiling" => (Ceiling, false, 0),
        "minecraft:under_floor" => (Floor, true, 0),
        "minecraft:under_ceiling" => (Ceiling, true, 0),
        "minecraft:deep_under_floor" => (Floor, true, 6),
        "minecraft:very_deep_under_floor" => (Floor, true, 30),
        "minecraft:not_underwater" => {
            return Some(Water {
                offset: -1,
                surface_depth_multiplier: 0,
                add_stone_depth: false,
            });
        }
        "minecraft:not_under_deep_water" => {
            return Some(Water {
                offset: -6,
                surface_depth_multiplier: -1,
                add_stone_depth: true,
            });
        }
        _ => return None,
    };
    Some(StoneDepth {
        offset: 0,
        add_surface_depth,
        secondary_depth_range,
        surface_type,
    })
}

fn biome_names<'de, D: serde::Deserializer<'de>>(
    source: D,
) -> std::result::Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Names {
        One(String),
        List(Vec<String>),
    }
    Ok(match Names::deserialize(source)? {
        Names::One(biome) => vec![biome],
        Names::List(biomes) => biomes,
    })
}

#[derive(Default)]
pub struct MaterialRegistry {
    pub rules: BTreeMap<String, Value>,
    pub conditions: BTreeMap<String, Value>,
}

pub enum CompiledMaterial<D = Value> {
    Builtin(String),
    Custom(MaterialRule<D>),
}

impl CompiledMaterial {
    pub(super) fn map_densities(
        &self,
        compile: &mut impl FnMut(&Value) -> Result<usize>,
    ) -> Result<CompiledMaterial<usize>> {
        Ok(match self {
            Self::Builtin(name) => CompiledMaterial::Builtin(name.clone()),
            Self::Custom(rule) => CompiledMaterial::Custom(rule.map_densities(compile)?),
        })
    }
}

#[derive(Serialize)]
pub enum MaterialRule<D = Value> {
    Block(MaterialBlock),
    Sequence(Vec<MaterialRule<D>>),
    Condition(MaterialCondition, Box<MaterialRule<D>>),
    OreVein(OreVein<D>),
    Badlands,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OreVein<D> {
    pub ore_block: MaterialBlock,
    pub raw_ore_block: MaterialBlock,
    pub filler_block: MaterialBlock,
    pub raw_ore_chance: f32,
    pub density: D,
    pub richness: D,
    pub filler_gap: D,
}

impl MaterialRule {
    fn map_densities(
        &self,
        compile: &mut impl FnMut(&Value) -> Result<usize>,
    ) -> Result<MaterialRule<usize>> {
        Ok(match self {
            Self::Block(block) => MaterialRule::Block(block.clone()),
            Self::Badlands => MaterialRule::Badlands,
            Self::Sequence(rules) => MaterialRule::Sequence(
                rules
                    .iter()
                    .map(|rule| rule.map_densities(compile))
                    .collect::<Result<_>>()?,
            ),
            Self::Condition(condition, rule) => {
                MaterialRule::Condition(condition.clone(), Box::new(rule.map_densities(compile)?))
            }
            Self::OreVein(rule) => MaterialRule::OreVein(OreVein {
                ore_block: rule.ore_block.clone(),
                raw_ore_block: rule.raw_ore_block.clone(),
                filler_block: rule.filler_block.clone(),
                raw_ore_chance: rule.raw_ore_chance,
                density: compile(&rule.density)?,
                richness: compile(&rule.richness)?,
                filler_gap: compile(&rule.filler_gap)?,
            }),
        })
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum MaterialBlock {
    Name(String),
    State {
        #[serde(alias = "Name")]
        id: String,
        #[serde(default, alias = "Properties", deserialize_with = "scalar_properties")]
        properties: BTreeMap<String, String>,
    },
}

/// The string property values: each property's codec, `valueCodec().fieldOf(name).orElseGet`,
/// gives a value that is not a string (as a JSON `false`) the property's default.
fn scalar_properties<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<BTreeMap<String, String>, D::Error> {
    let raw = BTreeMap::<String, Value>::deserialize(deserializer)?;
    Ok(raw
        .into_iter()
        .filter_map(|(key, value)| match value {
            Value::String(text) => Some((key, text)),
            _ => None,
        })
        .collect())
}

impl MaterialBlock {
    pub(super) fn name(&self) -> &str {
        match self {
            Self::Name(name) | Self::State { id: name, .. } => name,
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
enum RuleInput {
    #[serde(rename = "minecraft:block", alias = "block")]
    Block { result_state: MaterialBlock },
    #[serde(rename = "minecraft:sequence", alias = "sequence")]
    Sequence { sequence: Vec<Value> },
    #[serde(rename = "minecraft:condition", alias = "condition")]
    Condition { if_true: Value, then_run: Value },
    #[serde(rename = "minecraft:ore_vein", alias = "ore_vein")]
    OreVein(OreVein<Value>),
    #[serde(rename = "minecraft:bandlands", alias = "minecraft:badlands")]
    Badlands,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum MaterialCondition {
    #[serde(rename = "minecraft:not", alias = "not")]
    Not { invert: Box<MaterialCondition> },
    #[serde(rename = "minecraft:vertical_gradient", alias = "vertical_gradient")]
    VerticalGradient {
        random_name: String,
        true_at_and_below: VerticalAnchor,
        false_at_and_above: VerticalAnchor,
    },
    #[serde(rename = "minecraft:biome", alias = "biome")]
    Biome {
        #[serde(deserialize_with = "biome_names")]
        biome_is: Vec<String>,
    },
    #[serde(rename = "minecraft:noise_threshold", alias = "noise_threshold")]
    NoiseThreshold {
        noise: String,
        min_threshold: f64,
        max_threshold: f64,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        is_3d: bool,
    },
    #[serde(rename = "minecraft:y_above", alias = "y_above")]
    YAbove {
        anchor: VerticalAnchor,
        surface_depth_multiplier: i32,
        add_stone_depth: bool,
    },
    #[serde(rename = "minecraft:hole", alias = "hole")]
    Hole {},
    #[serde(rename = "minecraft:stone_depth", alias = "stone_depth")]
    StoneDepth {
        offset: i16,
        add_surface_depth: bool,
        secondary_depth_range: u16,
        surface_type: SurfaceType,
    },
    #[serde(rename = "minecraft:water", alias = "water")]
    Water {
        offset: i32,
        surface_depth_multiplier: i32,
        add_stone_depth: bool,
    },
}

// These atoms are inlined into Pumpkin's generated vanilla rules.
pub const REPLACEABLE_RULES: &[&str] = &["minecraft:bedrock_floor", "minecraft:bedrock_roof"];

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceType {
    Floor,
    Ceiling,
}

impl MaterialRegistry {
    pub(super) fn extend(&mut self, other: Self) -> Result<()> {
        for (kind, target, source) in [
            ("regla", &mut self.rules, other.rules),
            ("condición", &mut self.conditions, other.conditions),
        ] {
            for (id, value) in source {
                if target.insert(id.clone(), value).is_some() {
                    return Err(
                        format!("{kind} de material con identificador duplicado {id}").into(),
                    );
                }
            }
        }
        Ok(())
    }

    pub(super) fn validate(&self, parameters: &BTreeMap<String, NoiseParameters>) -> Result<()> {
        for id in self.conditions.keys() {
            self.condition(&Value::String(id.clone()), parameters)?;
        }
        for id in self.rules.keys() {
            self.compile(&Value::String(id.clone()), parameters)?;
        }
        Ok(())
    }

    pub(super) fn compile(
        &self,
        source: &Value,
        parameters: &BTreeMap<String, NoiseParameters>,
    ) -> Result<(CompiledMaterial, BTreeSet<String>)> {
        if let Some(id) = source.as_str() {
            let id = resource_id(id)?;
            if NATIVE_RULES.contains(&id.as_str()) && !self.rules.contains_key(&id) {
                return Ok((CompiledMaterial::Builtin(id), BTreeSet::new()));
            }
        }
        let mut compiler = MaterialCompiler {
            material: self,
            parameters,
            visiting: BTreeSet::new(),
            noise: BTreeSet::new(),
            nodes: 0,
        };
        let rule = compiler.rule(source, 0)?;
        Ok((CompiledMaterial::Custom(rule), compiler.noise))
    }

    pub fn compile_replacements(
        &self,
        parameters: &BTreeMap<String, NoiseParameters>,
    ) -> Result<BTreeMap<String, MaterialRule<usize>>> {
        REPLACEABLE_RULES
            .iter()
            .filter(|&&id| self.rules.contains_key(id))
            .map(
                |&id| match self.compile(&Value::String(id.into()), parameters)?.0 {
                    CompiledMaterial::Custom(rule) => Ok((
                        id.to_owned(),
                        rule.map_densities(&mut |_| {
                            Err(
                                format!("{id}: la sustitución requiere un grafo de densidad")
                                    .into(),
                            )
                        })?,
                    )),
                    CompiledMaterial::Builtin(_) => unreachable!("the rule exists in the registry"),
                },
            )
            .collect()
    }

    fn condition<'a>(
        &'a self,
        mut source: &'a Value,
        parameters: &BTreeMap<String, NoiseParameters>,
    ) -> Result<MaterialCondition> {
        let mut visited = BTreeSet::new();
        while let Some(id) = source.as_str() {
            let id = resource_id(id)?;
            if !visited.insert(id.clone()) {
                return Err(format!("ciclo en la condición de material {id}").into());
            }
            if let Some(condition) = self.conditions.get(&id) {
                source = condition;
            } else {
                return builtin_material_condition(&id)
                    .ok_or_else(|| format!("condición de material desconocida {id}").into());
            }
        }
        let mut condition: MaterialCondition = serde_json::from_value(source.clone())
            .map_err(|error| format!("condición de material {visited:?}: {error}"))?;
        Self::validate_condition(&mut condition, parameters)?;
        Ok(condition)
    }

    fn validate_condition(
        condition: &mut MaterialCondition,
        parameters: &BTreeMap<String, NoiseParameters>,
    ) -> Result<()> {
        match condition {
            MaterialCondition::Not { invert } => Self::validate_condition(invert, parameters)?,
            MaterialCondition::VerticalGradient {
                random_name,
                true_at_and_below,
                false_at_and_above,
            } => {
                true_at_and_below.validate()?;
                false_at_and_above.validate()?;
                *random_name = resource_id(random_name)?;
            }
            MaterialCondition::Biome { biome_is } => {
                for id in biome_is {
                    *id = match id.strip_prefix('#') {
                        Some(tag) => format!("#{}", resource_id(tag)?),
                        None => resource_id(id)?,
                    };
                }
            }
            MaterialCondition::NoiseThreshold {
                noise,
                min_threshold,
                max_threshold,
                ..
            } => {
                *noise = resource_id(noise)?;
                if let Some(parameters) = parameters.get(noise) {
                    parameters
                        .validate()
                        .map_err(|error| format!("{noise}: {error}"))?;
                } else if !noise.starts_with("minecraft:") {
                    return Err(format!(
                        "parámetros de ruido desconocidos {noise} en la condición de material"
                    )
                    .into());
                }
                if !min_threshold.is_finite()
                    || !max_threshold.is_finite()
                    || min_threshold > max_threshold
                {
                    return Err("umbrales de ruido de material inválidos".into());
                }
            }
            MaterialCondition::YAbove {
                anchor,
                surface_depth_multiplier,
                ..
            } => {
                anchor.validate()?;
                if !(-20..=20).contains(surface_depth_multiplier) {
                    return Err("surface_depth_multiplier fuera de -20..=20".into());
                }
            }
            MaterialCondition::Water {
                surface_depth_multiplier,
                ..
            } => {
                if !(-20..=20).contains(surface_depth_multiplier) {
                    return Err("surface_depth_multiplier fuera de -20..=20".into());
                }
            }
            MaterialCondition::Hole {} | MaterialCondition::StoneDepth { .. } => {}
        }
        Ok(())
    }
}

struct MaterialCompiler<'a> {
    material: &'a MaterialRegistry,
    parameters: &'a BTreeMap<String, NoiseParameters>,
    visiting: BTreeSet<String>,
    noise: BTreeSet<String>,
    nodes: usize,
}

impl MaterialCompiler<'_> {
    fn rule(&mut self, source: &Value, depth: usize) -> Result<MaterialRule> {
        if depth >= 96 || self.nodes >= 4096 {
            return Err("grafo de reglas de material fuera del límite del perfil".into());
        }
        self.nodes += 1;
        if let Some(id) = source.as_str() {
            let id = resource_id(id)?;
            if !self.visiting.insert(id.clone()) {
                return Err(format!("ciclo en la regla de material {id}").into());
            }
            let builtin;
            let rule = if let Some(rule) = self.material.rules.get(&id) {
                rule
            } else {
                builtin = builtin_material_rule(&id)
                    .ok_or_else(|| format!("regla de material desconocida {id}"))?;
                &builtin
            };
            let compiled = self
                .rule(rule, depth + 1)
                .map_err(|error| format!("{id}: {error}"))?;
            self.visiting.remove(&id);
            return Ok(compiled);
        }
        Ok(match serde_json::from_value(source.clone())? {
            RuleInput::Badlands => MaterialRule::Badlands,
            RuleInput::Block { result_state } => {
                resource_id(match &result_state {
                    MaterialBlock::Name(id) | MaterialBlock::State { id, .. } => id,
                })?;
                MaterialRule::Block(result_state)
            }
            RuleInput::Sequence { sequence } => MaterialRule::Sequence(
                sequence
                    .iter()
                    .map(|rule| self.rule(rule, depth + 1))
                    .collect::<Result<_>>()?,
            ),
            RuleInput::Condition { if_true, then_run } => {
                let condition = self.material.condition(&if_true, self.parameters)?;
                let mut leaf = &condition;
                while let MaterialCondition::Not { invert } = leaf {
                    leaf = invert;
                }
                if let MaterialCondition::NoiseThreshold { noise, .. } = leaf
                    && self.parameters.contains_key(noise)
                {
                    self.noise.insert(noise.clone());
                }
                MaterialRule::Condition(condition, Box::new(self.rule(&then_run, depth + 1)?))
            }
            RuleInput::OreVein(rule) => {
                for block in [&rule.ore_block, &rule.raw_ore_block, &rule.filler_block] {
                    resource_id(block.name())?;
                }
                if !(0.0..=1.0).contains(&rule.raw_ore_chance) {
                    return Err("raw_ore_chance fuera del rango 0..=1".into());
                }
                MaterialRule::OreVein(rule)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn resolves_vanilla_material_conditions_and_nested_rules() {
        let catalog = MaterialRegistry::default();
        let parameters = BTreeMap::new();
        assert!(matches!(
            catalog
                .condition(&json!("minecraft:on_floor"), &parameters)
                .unwrap(),
            MaterialCondition::StoneDepth {
                add_surface_depth: false,
                ..
            }
        ));
        catalog
            .condition(&json!("minecraft:not_under_deep_water"), &parameters)
            .unwrap();
        let (rule, _) = catalog
            .compile(&json!("minecraft:overworld/sulfur_cave_bands"), &parameters)
            .unwrap();
        let CompiledMaterial::Custom(MaterialRule::Sequence(rules)) = rule else {
            panic!("sulfur bands should expand to a sequence");
        };
        assert_eq!(rules.len(), 3);
        assert!(matches!(
            catalog.condition(&json!({"type":"minecraft:biome","biome_is":"plains"}), &parameters).unwrap(),
            MaterialCondition::Biome { biome_is } if biome_is == ["minecraft:plains"]
        ));
        assert!(matches!(
            catalog.condition(&json!({"type":"minecraft:biome","biome_is":"#void"}), &parameters).unwrap(),
            MaterialCondition::Biome { biome_is } if biome_is == ["#minecraft:void"]
        ));
    }

    #[test]
    fn compiles_nether_surface_conditions_with_builtin_noise_and_bounded_depth() {
        let materials = MaterialRegistry::default();
        let mut rule = json!({
            "type":"minecraft:condition",
            "if_true":{"type":"minecraft:y_above","anchor":{"below_top":5},
                "surface_depth_multiplier":-20,"add_stone_depth":true},
            "then_run":{"type":"minecraft:condition","if_true":{"type":"minecraft:hole"},
                "then_run":{"type":"minecraft:condition","if_true":{"type":"minecraft:noise_threshold",
                    "noise":"minecraft:netherrack","min_threshold":-1.0,"max_threshold":1.0},
                    "then_run":{"type":"minecraft:block","result_state":"minecraft:netherrack"}}}
        });
        let (_, parameters) = materials.compile(&rule, &BTreeMap::new()).unwrap();
        assert!(parameters.is_empty());
        rule["if_true"]["surface_depth_multiplier"] = json!(-21);
        assert!(
            materials
                .compile(&rule, &BTreeMap::new())
                .err()
                .unwrap()
                .to_string()
                .contains("surface_depth_multiplier")
        );
    }

    #[test]
    fn prefers_registered_vanilla_rule_and_tracks_noise_inside_negation() {
        let mut materials = MaterialRegistry::default();
        let noise = serde_json::from_value(json!({"base_octave": -4})).unwrap();
        let parameters = BTreeMap::from([("fixture:noise".into(), noise)]);
        let id = json!("minecraft:bedrock_roof");
        assert!(matches!(
            materials.compile(&id, &parameters).unwrap().0,
            CompiledMaterial::Builtin(_)
        ));
        materials.rules.insert(
            id.as_str().unwrap().into(),
            json!({
                "type": "minecraft:condition",
                "if_true": {"type": "minecraft:not", "invert": {
                    "type": "minecraft:noise_threshold", "noise": "fixture:noise",
                    "min_threshold": 0.0, "max_threshold": 1.0
                }},
                "then_run": {"type": "minecraft:block", "result_state": "minecraft:bedrock"}
            }),
        );
        let (rule, dependencies) = materials.compile(&id, &parameters).unwrap();
        assert!(matches!(
            rule,
            CompiledMaterial::Custom(MaterialRule::Condition(MaterialCondition::Not { .. }, _))
        ));
        assert_eq!(dependencies, BTreeSet::from(["fixture:noise".to_owned()]));
        assert!(
            materials
                .compile_replacements(&parameters)
                .unwrap()
                .contains_key("minecraft:bedrock_roof")
        );
    }
}
