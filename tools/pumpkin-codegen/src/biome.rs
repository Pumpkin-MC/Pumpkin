use heck::ToPascalCase;
use std::{collections::BTreeMap, fs};

use heck::ToShoutySnakeCase;
use proc_macro2::{Literal, Span, TokenStream};
use quote::{format_ident, quote};
use serde::Deserialize;
use serde_json::Value;
use syn::LitInt;

#[derive(Deserialize)]
struct GeyserBiomeMapping {
    bedrock_id: u8,
}

fn deserialize_carvers<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StringOrVec {
        String(String),
        Vec(Vec<String>),
    }

    match Option::<StringOrVec>::deserialize(deserializer)? {
        Some(StringOrVec::String(s)) => Ok(vec![s]),
        Some(StringOrVec::Vec(v)) => Ok(v),
        None => Ok(Vec::new()),
    }
}

/// Raw deserialization shape for a single biome entry from `biome.json`.
#[derive(Deserialize)]
pub struct Biome {
    /// Whether this biome has precipitation (rain or snow).
    has_precipitation: bool,
    /// Base temperature of the biome affecting weather and foliage color.
    temperature: f32,
    /// Downfall value affecting how wet the biome is (influences snow/rain).
    downfall: f32,
    /// Optional modifier that changes how temperature is applied.
    temperature_modifier: Option<TemperatureModifier>,
    #[serde(default, deserialize_with = "deserialize_carvers")]
    pub carvers: Vec<String>,
    /// Nested lists of feature resource-location strings applied during world generation.
    features: Vec<Vec<String>>,
    /// Probability per chunk tick that a creature spawns, if not overridden per-biome.
    creature_spawn_probability: Option<f32>,
    /// Spawn group data for each entity category in this biome.
    #[serde(default)]
    spawners: SpawnGroups,
    /// Per-entity spawn cost budget entries, keyed by namespaced entity ID.
    #[serde(default)]
    spawn_costs: BTreeMap<String, SpawnCosts>,
    /// Environment attributes; 26.4 stores natural mob spawns here.
    #[serde(default)]
    attributes: BTreeMap<String, Value>,
    /// Numeric registry ID assigned to this biome.
    #[serde(default)]
    pub id: u8,
}

impl Biome {
    fn attr_f32(&self, key: &str) -> Option<f32> {
        let val = self.attributes.get(key)?;
        val.as_f64()
            .or_else(|| val.get("argument").and_then(Value::as_f64))
            .map(|v| v as f32)
    }

    /// Replaces the spawners and spawn costs with the ones from the 26.4
    /// `natural_mob_spawns` attribute, panicking if the spawn list is malformed.
    fn apply_natural_mob_spawns(&mut self, name: &str) {
        if self.creature_spawn_probability.is_none() {
            self.creature_spawn_probability =
                self.attr_f32("minecraft:gameplay/creature_world_gen_spawn_probability");
        }
        let Some(attr) = self.attributes.get("minecraft:gameplay/natural_mob_spawns") else {
            return;
        };
        let Some(argument) = attr.get("argument") else {
            return;
        };
        if let Some(spawns) = argument.get("spawns_by_category") {
            self.spawners = serde_json::from_value(spawns.clone())
                .unwrap_or_else(|e| panic!("Failed to parse spawns for biome {name}: {e}"));
        }
        if let Some(costs) = argument.get("spawn_costs")
            && let Ok(spawn_costs) = serde_json::from_value(costs.clone())
        {
            self.spawn_costs = spawn_costs;
        }
    }
}

/// Spawn group data for all entity categories within a biome.
#[derive(Deserialize, Default, PartialEq, Eq, Hash)]
struct SpawnGroups {
    /// Hostile mob spawners for this biome.
    #[serde(default)]
    monster: Vec<Spawner>,
    /// Ambient creature spawners (e.g. bats) for this biome.
    #[serde(default)]
    ambient: Vec<Spawner>,
    /// Axolotl spawners for this biome.
    #[serde(default)]
    axolotls: Vec<Spawner>,
    /// Passive creature spawners (e.g. cows, sheep) for this biome.
    #[serde(default)]
    creature: Vec<Spawner>,
    /// Miscellaneous entity spawners for this biome.
    #[serde(default)]
    misc: Vec<Spawner>,
    /// Underground water creature spawners (e.g. glow squid) for this biome.
    #[serde(default)]
    underground_water_creature: Vec<Spawner>,
    /// Water ambient spawners (e.g. fish) for this biome.
    #[serde(default)]
    water_ambient: Vec<Spawner>,
    /// Water creature spawners (e.g. dolphins) for this biome.
    #[serde(default)]
    water_creature: Vec<Spawner>,
}

/// A single entity spawner entry within a spawn group, as defined in `biome.json`.
#[derive(Hash, PartialEq, Eq)]
struct Spawner {
    /// Namespaced entity type ID (e.g. `"minecraft:zombie"`).
    r#type: String,
    /// Minimum number of entities in a spawn group.
    min_count: i32,
    /// Maximum number of entities in a spawn group.
    max_count: i32,
    /// Relative spawn weight within the spawn group.
    weight: i32,
}

impl<'de> Deserialize<'de> for Spawner {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Raw {
            r#type: String,
            #[serde(default, alias = "minCount")]
            min_count: Option<i32>,
            #[serde(default, alias = "maxCount")]
            max_count: Option<i32>,
            #[serde(default)]
            count: Option<Value>,
            weight: i32,
        }

        let raw = Raw::deserialize(deserializer)?;
        let (min_count, max_count) = match raw.count {
            Some(Value::Number(n)) => {
                let value = n.as_i64().unwrap_or(1) as i32;
                (value, value)
            }
            Some(Value::Object(object)) => {
                let min = object
                    .get("min_inclusive")
                    .and_then(Value::as_i64)
                    .unwrap_or(1) as i32;
                let max = object
                    .get("max_inclusive")
                    .and_then(Value::as_i64)
                    .unwrap_or(min as i64) as i32;
                (min, max)
            }
            _ => (raw.min_count.unwrap_or(1), raw.max_count.unwrap_or(1)),
        };
        Ok(Self {
            r#type: raw.r#type,
            min_count,
            max_count,
            weight: raw.weight,
        })
    }
}

impl Spawner {
    /// Converts this spawner entry into a `TokenStream` for use in generated code.
    pub fn to_tokens(&self) -> TokenStream {
        let r#type = &self.r#type;
        let min_count = &self.min_count;
        let max_count = &self.max_count;
        let weight = &self.weight;
        quote! {
            Spawner {
                r#type: #r#type,
                min_count: #min_count,
                max_count: #max_count,
                weight: #weight,
            }
        }
    }
}

/// Mob spawn cost data controlling how this entity affects biome spawn budgets.
#[derive(Deserialize, PartialEq)]
struct SpawnCosts {
    /// Maximum energy this entity type may consume from the spawn budget.
    energy_budget: f64,
    /// Energy cost charged to the budget each time this entity spawns.
    charge: f64,
}

impl SpawnCosts {
    /// Converts these spawn costs into a `TokenStream` for use in generated code.
    pub fn to_tokens(&self) -> TokenStream {
        let energy_budget = &self.energy_budget;
        let charge = &self.charge;
        quote! {
            SpawnCosts {
                energy_budget: #energy_budget,
                charge: #charge,
            }
        }
    }
}

/// Optional modifier that adjusts how biome temperature behaves (e.g. frozen biomes).
#[derive(Deserialize, Clone)]
#[serde(rename_all = "snake_case")]
enum TemperatureModifier {
    /// No modification; temperature is used as-is.
    None,
    /// Temperature is forced below freezing regardless of the base value.
    Frozen,
}

/// An inclusive range used as one dimension in the multi-noise biome source tree.
#[derive(Deserialize)]
struct ParameterRange {
    /// Lower bound of the noise range (inclusive).
    min: i64,
    /// Upper bound of the noise range (inclusive).
    max: i64,
}

/// A node in the multi-noise biome source k-d tree, either a leaf (resolved biome)
/// or a branch (spatial partition with child nodes).
#[derive(Deserialize)]
#[serde(tag = "_type", rename_all = "lowercase")]
enum BiomeTree {
    /// A terminal node resolving to a specific biome.
    Leaf {
        /// The seven noise-parameter ranges defining this leaf's position in parameter space.
        parameters: [ParameterRange; 7],
        /// Namespaced biome resource location (e.g. `"minecraft:plains"`).
        biome: String,
    },
    /// An interior node that partitions parameter space and delegates to child nodes.
    Branch {
        /// The seven noise-parameter ranges bounding this branch's region.
        parameters: [ParameterRange; 7],
        /// Child nodes of this branch (leaves or further branches).
        #[serde(rename = "subTree")]
        nodes: Box<[Self]>,
    },
}

struct FlatNode {
    min: [i16; 7],
    max: [i16; 7],
    child_or_leaf: i16,
    len: u16,
}

impl FlatNode {
    fn into_token_stream(self) -> TokenStream {
        let min = self.min.map(Literal::i16_unsuffixed);
        let max = self.max.map(Literal::i16_unsuffixed);
        let child_or_leaf = Literal::i16_unsuffixed(self.child_or_leaf);
        let len = Literal::u16_unsuffixed(self.len);
        quote! {
            FlatBiomeNode::new([#(#min),*], [#(#max),*], #child_or_leaf, #len)
        }
    }
}

impl BiomeTree {
    fn flatten(&self, biome_ids: &BTreeMap<String, u8>) -> (Vec<FlatNode>, usize, FlatNode) {
        fn flatten_children(
            children: &[BiomeTree],
            biome_ids: &BTreeMap<String, u8>,
            out: &mut Vec<FlatNode>,
        ) -> usize {
            let start = out.len();
            out.resize_with(start + children.len(), || FlatNode {
                min: [0; 7],
                max: [0; 7],
                child_or_leaf: 0,
                len: 0,
            });
            for (i, child) in children.iter().enumerate() {
                let params = match child {
                    BiomeTree::Leaf { parameters, .. } | BiomeTree::Branch { parameters, .. } => {
                        parameters
                    }
                };
                let min = std::array::from_fn(|d| {
                    i16::try_from(params[d].min).expect("biome parameter min out of i16 range")
                });
                let max = std::array::from_fn(|d| {
                    i16::try_from(params[d].max).expect("biome parameter max out of i16 range")
                });
                match child {
                    BiomeTree::Leaf { biome, .. } => {
                        let stem = biome.strip_prefix("minecraft:").unwrap_or(biome);
                        let biome_id = *biome_ids
                            .get(stem)
                            .unwrap_or_else(|| panic!("Unknown biome in biome tree: {biome}"));
                        out[start + i] = FlatNode {
                            min,
                            max,
                            child_or_leaf: !i16::from(biome_id),
                            len: 0,
                        };
                    }
                    BiomeTree::Branch {
                        nodes: grand_children,
                        ..
                    } => {
                        let child_start = flatten_children(grand_children, biome_ids, out);
                        out[start + i] = FlatNode {
                            min,
                            max,
                            child_or_leaf: i16::try_from(child_start)
                                .expect("flat biome node index out of i16 range"),
                            len: u16::try_from(grand_children.len())
                                .expect("flat biome branch len out of u16 range"),
                        };
                    }
                }
            }
            start
        }

        let Self::Branch {
            nodes: root_children,
            ..
        } = self
        else {
            panic!("BiomeTree root must be a Branch");
        };
        let mut out = Vec::new();
        flatten_children(root_children, biome_ids, &mut out);
        assert!(!out.is_empty(), "BiomeTree must contain at least one node");
        let mut root_min = [i16::MAX; 7];
        let mut root_max = [i16::MIN; 7];
        for node in &out {
            for d in 0..7 {
                assert!(
                    node.min[d] <= node.max[d],
                    "biome parameter min > max on axis {d}"
                );
                root_min[d] = root_min[d].min(node.min[d]);
                root_max[d] = root_max[d].max(node.max[d]);
            }
        }
        let root_bounds = FlatNode {
            min: root_min,
            max: root_max,
            child_or_leaf: 0,
            len: 0,
        };
        (out, root_children.len(), root_bounds)
    }
}

/// Root container holding the overworld and nether multi-noise biome source trees.
#[derive(Deserialize)]
struct MultiNoiseBiomeSuppliers {
    /// Multi-noise k-d tree used to resolve biomes in the overworld dimension.
    overworld: BiomeTree,
    /// Multi-noise k-d tree used to resolve biomes in the nether dimension.
    nether: BiomeTree,
}

/// Generates the `TokenStream` for the `Biome` struct, its constants, lookup methods,
/// and the pre-flattened multi-noise biome source trees.
pub fn build() -> TokenStream {
    let dir = std::path::Path::new("../../assets/datapack/data/minecraft/worldgen/biome");
    let mut biomes: BTreeMap<String, Biome> = BTreeMap::new();
    let mut entries: Vec<_> = fs::read_dir(dir)
        .expect("Missing worldgen/biome directory")
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "json"))
        .collect();
    entries.sort_by_key(|e| e.path());

    for (i, entry) in entries.iter().enumerate() {
        let stem = entry
            .path()
            .file_stem()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let content = fs::read_to_string(entry.path()).expect("Failed to read biome file");
        let mut biome: Biome = serde_json::from_str(&content).expect("Failed to parse biome JSON");
        biome.apply_natural_mob_spawns(&stem);
        biome.id = i as u8;
        biomes.insert(stem, biome);
    }

    let biome_trees: MultiNoiseBiomeSuppliers = serde_json::from_str(
        &fs::read_to_string("../../assets/multi_noise_biome_tree.json").unwrap(),
    )
    .expect("Failed to parse multi_noise_biome_tree.json");
    let bedrock_biomes: BTreeMap<String, GeyserBiomeMapping> =
        serde_json::from_str(&fs::read_to_string("../../assets/bedrock/biomes.json").unwrap())
            .expect("Failed to parse biomes.json");

    let mut variants = TokenStream::new();
    let mut name_to_type = TokenStream::new();
    let mut id_to_type = TokenStream::new();
    let mut all_variants = TokenStream::new();

    let biome_ids: BTreeMap<String, u8> = biomes.iter().map(|(k, v)| (k.clone(), v.id)).collect();

    let charged_entities: std::collections::BTreeSet<_> = biomes
        .values()
        .flat_map(|biome| biome.spawn_costs.keys())
        .map(|name| name.strip_prefix("minecraft:").unwrap().to_owned())
        .collect();

    for (name, biome) in biomes {
        let full_name = format!("minecraft:{name}");
        let be_network_id = bedrock_biomes
            .get(&full_name)
            .map(|mapping| mapping.bedrock_id)
            .unwrap_or(1);

        // let full_name = format!("minecraft:{name}");
        let format_name = format_ident!("{}", name.to_shouty_snake_case());
        let has_precipitation = biome.has_precipitation;
        let temperature = biome.temperature;
        let boolean_attributes: Vec<_> = biome.attributes.iter().filter_map(|(name, value)| {
            let value = value.as_bool().or_else(|| value.get("argument").and_then(Value::as_bool))?;
            let name = name.strip_prefix("minecraft:").unwrap_or(name);
            let variant = format_ident!("{}", name.replace('/', "_").to_pascal_case());
            Some(quote! { (crate::environment_attribute::EnvironmentAttribute::#variant, #value) })
        }).collect();
        let downfall = biome.downfall;
        let carvers: Vec<TokenStream> = biome
            .carvers
            .iter()
            .map(|c| {
                let name = c.strip_prefix("minecraft:").unwrap_or(c);
                let variant_name = format_ident!("{}", name.to_uppercase());
                quote! { &crate::carver::#variant_name }
            })
            .collect();
        let features: Vec<TokenStream> = biome
            .features
            .iter()
            .map(|step| {
                let step_features: Vec<TokenStream> = step
                    .iter()
                    .map(|f| {
                        let name = f.strip_prefix("minecraft:").unwrap_or(f);
                        let variant_name = format_ident!("{}", name.to_pascal_case());
                        quote! { crate::placed_feature::PlacedFeature::#variant_name }
                    })
                    .collect();
                quote! { &[#(#step_features),*] }
            })
            .collect();

        let creature_spawn_probability = &biome.creature_spawn_probability.unwrap_or(0.1);
        let temperature_modifier = biome
            .temperature_modifier
            .unwrap_or(TemperatureModifier::None);

        let monster: Vec<_> = biome
            .spawners
            .monster
            .iter()
            .map(Spawner::to_tokens)
            .collect();
        let ambient: Vec<_> = biome
            .spawners
            .ambient
            .iter()
            .map(Spawner::to_tokens)
            .collect();
        let axolotls: Vec<_> = biome
            .spawners
            .axolotls
            .iter()
            .map(Spawner::to_tokens)
            .collect();
        let creature: Vec<_> = biome
            .spawners
            .creature
            .iter()
            .map(Spawner::to_tokens)
            .collect();
        let misc: Vec<_> = biome.spawners.misc.iter().map(Spawner::to_tokens).collect();
        let underground_water_creature: Vec<_> = biome
            .spawners
            .underground_water_creature
            .iter()
            .map(Spawner::to_tokens)
            .collect();
        let water_ambient: Vec<_> = biome
            .spawners
            .water_ambient
            .iter()
            .map(Spawner::to_tokens)
            .collect();
        let water_creature: Vec<_> = biome
            .spawners
            .water_creature
            .iter()
            .map(Spawner::to_tokens)
            .collect();

        let spawners = quote! {
            SpawnGroups {
                monster: &[#(#monster),*],
                ambient: &[#(#ambient),*],
                axolotls: &[#(#axolotls),*],
                creature: &[#(#creature),*],
                misc: &[#(#misc),*],
                underground_water_creature: &[#(#underground_water_creature),*],
                water_ambient: &[#(#water_ambient),*],
                water_creature: &[#(#water_creature),*],
            }
        };

        let spawn_costs: Vec<_> = biome
            .spawn_costs
            .iter()
            .map(|(name, cost)| {
                let cost_token = cost.to_tokens();
                let entity_type = name.strip_prefix("minecraft:").unwrap();
                quote! {
                    #entity_type => #cost_token
                }
            })
            .collect();

        let temperature_modifier = match temperature_modifier {
            TemperatureModifier::Frozen => quote! { TemperatureModifier::Frozen },
            TemperatureModifier::None => quote! { TemperatureModifier::None },
        };
        let index = LitInt::new(&biome.id.to_string(), Span::call_site());

        variants.extend([quote! {
            pub const #format_name: Biome = Biome {
                id: #index,
                registry_id: #name,
                be_network_id: #be_network_id,
                boolean_attributes: &[#(#boolean_attributes),*],
                weather: Weather::new(
                     #has_precipitation,
                     #temperature,
                     #temperature_modifier,
                     #downfall
                ),
                features: &[#(#features),*],
                carvers: &[#(#carvers),*],
                creature_spawn_probability: #creature_spawn_probability,
                spawners: #spawners,
                spawn_costs: phf::phf_map! {
                    #(#spawn_costs),*
                },
            };
        }]);

        name_to_type.extend(quote! { #name => Some(&Self::#format_name), });
        id_to_type.extend(quote! { #index => Some(&Self::#format_name), });
        all_variants.extend(quote! { &Self::#format_name, });
    }

    let (overworld_flat_nodes, overworld_root_len, overworld_root_bounds) =
        biome_trees.overworld.flatten(&biome_ids);
    let overworld_node_count = overworld_flat_nodes.len();
    let overworld_flat_tokens: Vec<_> = overworld_flat_nodes
        .into_iter()
        .map(FlatNode::into_token_stream)
        .collect();
    let overworld_root_bounds = overworld_root_bounds.into_token_stream();

    let (nether_flat_nodes, nether_root_len, nether_root_bounds) =
        biome_trees.nether.flatten(&biome_ids);
    let nether_node_count = nether_flat_nodes.len();
    let nether_flat_tokens: Vec<_> = nether_flat_nodes
        .into_iter()
        .map(FlatNode::into_token_stream)
        .collect();
    let nether_root_bounds = nether_root_bounds.into_token_stream();
    quote! {
        use crate::biome::de::Deserialize;
        use crate::entity_type::EntityType;
        use crate::tag::Taggable;
        use crate::tag::RegistryKey;
        use pumpkin_util::biome::{TemperatureModifier, Weather};
        use serde::{Deserializer, de};
        use std::{fmt, hash::{Hasher, Hash}};

        #[derive(Debug)]
        pub struct Biome {
            pub id: u8,
            pub registry_id: &'static str,
            pub be_network_id: u8,
            pub boolean_attributes: &'static [(crate::environment_attribute::EnvironmentAttribute, bool)],
            pub weather: Weather,
            pub carvers: &'static [&'static crate::carver::CarverConfig],
            pub features: &'static [&'static [crate::placed_feature::PlacedFeature]],
            pub creature_spawn_probability: f32,
            pub spawners: SpawnGroups,
            pub spawn_costs: phf::Map<&'static str, SpawnCosts>,
        }

        impl PartialEq<u8> for Biome {
            fn eq(&self, other: &u8) -> bool {
                self.id == *other
            }
        }

        impl PartialEq<Biome> for u8 {
            fn eq(&self, other: &Biome) -> bool {
                *self == other.id
            }
        }

        #[derive(Debug)]
        pub struct SpawnGroups {
            pub monster: &'static [Spawner],
            pub ambient: &'static [Spawner],
            pub axolotls: &'static [Spawner],
            pub creature: &'static [Spawner],
            pub misc: &'static [Spawner],
            pub underground_water_creature: &'static [Spawner],
            pub water_ambient: &'static [Spawner],
            pub water_creature: &'static [Spawner],
        }

        #[derive(Debug)]
        pub struct Spawner {
            pub r#type: &'static str,
            pub min_count: i32,
            pub max_count: i32,
            pub weight: i32,
        }

        impl PartialEq for Biome {
            fn eq(&self, other: &Biome) -> bool {
                self.id == other.id
            }
        }

        impl Eq for Biome {}

        impl Hash for Biome {
            fn hash<H: Hasher>(&self, state: &mut H) {
                self.id.hash(state);
            }
        }

        #[derive(Debug)]
        pub struct SpawnCosts {
            pub energy_budget: f64,
            pub charge: f64,
        }

        impl<'de> Deserialize<'de> for &'static Biome {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                struct BiomeVisitor;

                impl de::Visitor<'_> for BiomeVisitor {
                    type Value = &'static Biome;

                    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                        formatter.write_str("a biome name as a string")
                    }

                    fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                        self.visit_str(&v)
                    }

                    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                        let biome = Biome::from_name(value.strip_prefix("minecraft:").unwrap_or(value));
                        biome.ok_or_else(|| E::unknown_variant(value, &["unknown biome"]))
                    }
                }

                deserializer.deserialize_str(BiomeVisitor)
            }
        }

        impl SpawnCosts {
            pub fn applies_to(entity_type: &EntityType) -> bool {
                matches!(entity_type.resource_name, #(#charged_entities)|*)
            }
        }

        impl Biome {
            #variants

            pub const ALL: &'static [&'static Self] = &[#all_variants];

            pub fn from_name(name: &str) -> Option<&'static Self> {
                match name {
                    #name_to_type
                    _ => None
                }
            }

            pub const fn from_id(id: u8) -> Option<&'static Self> {
                match id {
                    #id_to_type
                    _ => None
                }
            }
        }

        impl Taggable for Biome {
            #[inline]
            fn registry_id(&self) -> u16 {
                self.id as u16
            }
            #[inline]
            fn tag_key() -> RegistryKey {
                RegistryKey::WorldgenBiome
            }
            #[inline]
            fn registry_key(&self) -> &str {
                self.registry_id
            }
        }

        pub const QUANTIZATION_FACTOR: f32 = 10000.0;

        #[inline]
        #[must_use]
        pub const fn quantize_coord(coord: f32) -> i64 {
            (coord * QUANTIZATION_FACTOR) as i64
        }

        #[inline]
        #[must_use]
        pub const fn unquantize_coord(coord: i64) -> f32 {
            coord as f32 / QUANTIZATION_FACTOR
        }

        #[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
        pub struct Parameter {
            pub min: i64,
            pub max: i64,
        }

        pub type ParameterRange = Parameter;

        impl Parameter {
            #[must_use]
            pub const fn new(min: i64, max: i64) -> Self {
                Self { min, max }
            }

            #[must_use]
            pub const fn point(min: f32) -> Self {
                Self::span(min, min)
            }

            #[must_use]
            pub const fn span(min: f32, max: f32) -> Self {
                assert!(min <= max, "min > max");
                Self {
                    min: quantize_coord(min),
                    max: quantize_coord(max),
                }
            }

            #[must_use]
            pub const fn span_quantized(min: i64, max: i64) -> Self {
                assert!(min <= max, "min > max");
                Self { min, max }
            }

            #[inline]
            #[must_use]
            pub const fn calc_distance(&self, noise: i64) -> i64 {
                self.distance(noise)
            }

            #[inline]
            #[must_use]
            pub const fn distance(&self, target: i64) -> i64 {
                let above = target - self.max + 1;
                let below = self.min - target;
                if above > 0 {
                    above
                } else if below > 0 {
                    below
                } else {
                    0
                }
            }

            #[inline]
            #[must_use]
            pub const fn distance_parameter(&self, target: &Self) -> i64 {
                let above = target.min - self.max;
                let below = self.min - target.max;
                if above > 0 {
                    above
                } else if below > 0 {
                    below
                } else {
                    0
                }
            }

            #[inline]
            #[must_use]
            pub const fn span_with(&self, other: Option<&Self>) -> Self {
                match other {
                    None => *self,
                    Some(other) => Self {
                        min: if self.min < other.min { self.min } else { other.min },
                        max: if self.max > other.max { self.max } else { other.max },
                    },
                }
            }
        }

        impl fmt::Display for Parameter {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                if self.min == self.max {
                    write!(f, "{}", self.min)
                } else {
                    write!(f, "[{}-{}]", self.min, self.max)
                }
            }
        }

        #[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
        pub struct TargetPoint {
            pub temperature: i64,
            pub humidity: i64,
            pub continentalness: i64,
            pub erosion: i64,
            pub depth: i64,
            pub weirdness: i64,
        }

        impl TargetPoint {
            #[must_use]
            pub const fn new(
                temperature: i64,
                humidity: i64,
                continentalness: i64,
                erosion: i64,
                depth: i64,
                weirdness: i64,
            ) -> Self {
                Self {
                    temperature,
                    humidity,
                    continentalness,
                    erosion,
                    depth,
                    weirdness,
                }
            }

            #[must_use]
            pub const fn to_parameter_array(&self) -> [i64; 7] {
                [
                    self.temperature,
                    self.humidity,
                    self.continentalness,
                    self.erosion,
                    self.depth,
                    self.weirdness,
                    0,
                ]
            }

            #[must_use]
            pub const fn convert_to_list(&self) -> [i64; 7] {
                self.to_parameter_array()
            }
        }

        #[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
        pub struct ParameterPoint {
            pub temperature: Parameter,
            pub humidity: Parameter,
            pub continentalness: Parameter,
            pub erosion: Parameter,
            pub depth: Parameter,
            pub weirdness: Parameter,
            pub offset: i64,
        }

        impl ParameterPoint {
            #[must_use]
            pub const fn new(
                temperature: Parameter,
                humidity: Parameter,
                continentalness: Parameter,
                erosion: Parameter,
                depth: Parameter,
                weirdness: Parameter,
                offset: i64,
            ) -> Self {
                Self {
                    temperature,
                    humidity,
                    continentalness,
                    erosion,
                    depth,
                    weirdness,
                    offset,
                }
            }

            #[inline]
            #[must_use]
            pub const fn fitness(&self, target: &TargetPoint) -> i64 {
                let temp_dist = self.temperature.distance(target.temperature);
                let hum_dist = self.humidity.distance(target.humidity);
                let cont_dist = self.continentalness.distance(target.continentalness);
                let ero_dist = self.erosion.distance(target.erosion);
                let dep_dist = self.depth.distance(target.depth);
                let wei_dist = self.weirdness.distance(target.weirdness);

                temp_dist * temp_dist
                    + hum_dist * hum_dist
                    + cont_dist * cont_dist
                    + ero_dist * ero_dist
                    + dep_dist * dep_dist
                    + wei_dist * wei_dist
                    + self.offset * self.offset
            }

            #[must_use]
            pub const fn parameter_space(&self) -> [Parameter; 7] {
                [
                    self.temperature,
                    self.humidity,
                    self.continentalness,
                    self.erosion,
                    self.depth,
                    self.weirdness,
                    Parameter::new(self.offset, self.offset),
                ]
            }
        }

        #[must_use]
        pub const fn target(
            temperature: f32,
            humidity: f32,
            continentalness: f32,
            erosion: f32,
            depth: f32,
            weirdness: f32,
        ) -> TargetPoint {
            TargetPoint::new(
                quantize_coord(temperature),
                quantize_coord(humidity),
                quantize_coord(continentalness),
                quantize_coord(erosion),
                quantize_coord(depth),
                quantize_coord(weirdness),
            )
        }

        #[must_use]
        pub const fn parameters(
            temperature: f32,
            humidity: f32,
            continentalness: f32,
            erosion: f32,
            depth: f32,
            weirdness: f32,
            offset: f32,
        ) -> ParameterPoint {
            ParameterPoint::new(
                Parameter::point(temperature),
                Parameter::point(humidity),
                Parameter::point(continentalness),
                Parameter::point(erosion),
                Parameter::point(depth),
                Parameter::point(weirdness),
                quantize_coord(offset),
            )
        }

        #[repr(C, align(32))]
        #[derive(Clone, Copy, Debug)]
        pub struct FlatBiomeNode {
            pub min: [i16; 7],
            pub max: [i16; 7],
            /// `< 0` for a leaf (`biome_id = (!child_or_leaf) as u8`); `>= 0` for a branch's first child index.
            pub child_or_leaf: i16,
            pub len: u16,
        }

        impl FlatBiomeNode {
            pub const fn new(min: [i16; 7], max: [i16; 7], child_or_leaf: i16, len: u16) -> Self {
                Self {
                    min,
                    max,
                    child_or_leaf,
                    len,
                }
            }
        }

        const _: () = assert!(std::mem::size_of::<FlatBiomeNode>() == 32);

        #[derive(Clone, Copy, Debug)]
        pub struct StaticFlatBiomeTree {
            pub nodes: &'static [FlatBiomeNode],
            pub root_len: usize,
            pub root_bounds: FlatBiomeNode,
        }

        static OVERWORLD_FLAT_BIOME_NODES: [FlatBiomeNode; #overworld_node_count] =
            [#(#overworld_flat_tokens),*];
        pub const OVERWORLD_FLAT_BIOME_TREE: StaticFlatBiomeTree = StaticFlatBiomeTree {
            nodes: &OVERWORLD_FLAT_BIOME_NODES,
            root_len: #overworld_root_len,
            root_bounds: #overworld_root_bounds,
        };

        static NETHER_FLAT_BIOME_NODES: [FlatBiomeNode; #nether_node_count] =
            [#(#nether_flat_tokens),*];
        pub const NETHER_FLAT_BIOME_TREE: StaticFlatBiomeTree = StaticFlatBiomeTree {
            nodes: &NETHER_FLAT_BIOME_NODES,
            root_len: #nether_root_len,
            root_bounds: #nether_root_bounds,
        };
    }
}
