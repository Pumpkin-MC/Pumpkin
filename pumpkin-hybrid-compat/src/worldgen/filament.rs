//! Filament 1.8 block definitions (`data/<namespace>/filament/block/`).
//!
//! Filament registers each definition as a block and its item, and Polymer shows clients a vanilla
//! state picked per model. This module reads the definitions the host reproduces.

use super::tags::valid_resource_id;
use crate::Result;
use serde::Deserialize;
use serde::de::{MapAccess, Visitor};
use serde_json::Value;
use std::fmt;

/// A Polymer block model: the model and its rotation, compared as a whole by Polymer.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BlockModel {
    pub model: String,
    pub x: i32,
    pub y: i32,
    pub uvlock: bool,
    pub weight: i32,
}

impl<'de> Deserialize<'de> for BlockModel {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Full {
            model: String,
            #[serde(default)]
            x: i32,
            #[serde(default)]
            y: i32,
            #[serde(default)]
            uvlock: bool,
            #[serde(default = "one")]
            weight: i32,
        }
        fn one() -> i32 {
            1
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Form {
            Id(String),
            Full(Full),
        }
        let full = match Form::deserialize(deserializer)? {
            Form::Id(model) => Full {
                model,
                x: 0,
                y: 0,
                uvlock: false,
                weight: 1,
            },
            Form::Full(full) => full,
        };
        if !valid_resource_id(&full.model) {
            return Err(serde::de::Error::custom(format!(
                "modelo inválido {:?}",
                full.model
            )));
        }
        Ok(Self {
            model: full.model,
            x: full.x,
            y: full.y,
            uvlock: full.uvlock,
            weight: full.weight,
        })
    }
}

/// `block_resource.models`, in document order: Polymer assigns states in this order.
#[derive(Debug, Default)]
pub struct OrderedModels(pub Vec<(String, BlockModel)>);

impl<'de> Deserialize<'de> for OrderedModels {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        struct Ordered;
        impl<'de> Visitor<'de> for Ordered {
            type Value = OrderedModels;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("un objeto de modelos por estado")
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut models = Vec::new();
                while let Some((key, model)) = map.next_entry::<String, BlockModel>()? {
                    if models.iter().any(|(existing, _)| existing == &key) {
                        return Err(serde::de::Error::custom(format!("estado {key} repetido")));
                    }
                    models.push((key, model));
                }
                Ok(OrderedModels(models))
            }
        }
        deserializer.deserialize_map(Ordered)
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Resource {
    models: OrderedModels,
}

/// `block_model_type`: one type for every state, or one per state key.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum ModelTypes {
    Single(String),
    ByState(std::collections::BTreeMap<String, String>),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilamentBlockProperties {
    #[serde(default = "stone")]
    pub block_base: String,
    #[serde(default = "yes")]
    pub requires_tool: bool,
    pub explosion_resistance: Option<f32>,
    pub destroy_time: Option<f32>,
    pub is_suffocating: Option<bool>,
    pub redstone_conductor: Option<bool>,
    pub light_emission: Option<u8>,
    #[serde(default)]
    pub transparent: bool,
    #[serde(default)]
    pub allows_spawning: bool,
    #[serde(default)]
    pub replaceable: bool,
    #[serde(default = "yes")]
    pub collision: bool,
    #[serde(default = "yes")]
    pub solid: bool,
    #[serde(default = "push")]
    pub push_reaction: String,
    pub loot_table: Option<String>,
    #[serde(default)]
    pub r#virtual: bool,
    #[serde(default = "yes")]
    pub show_break_particles: bool,
    // Item properties of the block item.
    #[serde(default = "stack")]
    pub stack_size: u8,
    #[serde(default)]
    pub fire_resistant: bool,
    #[serde(default)]
    pub copy_components: bool,
}

fn stone() -> String {
    "minecraft:stone".into()
}
const fn yes() -> bool {
    true
}
fn push() -> String {
    "normal".into()
}
const fn stack() -> u8 {
    64
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    id: String,
    #[serde(default)]
    block_tags: Vec<String>,
    item_resource: Option<Value>,
    block_resource: Resource,
    block_model_type: Option<ModelTypes>,
    properties: FilamentBlockProperties,
    #[serde(default)]
    behaviour: serde_json::Map<String, Value>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDecoration {
    id: String,
    #[serde(default)]
    block_tags: Vec<String>,
    size: Option<[f32; 2]>,
    item_resource: Resource,
    properties: serde_json::Map<String, Value>,
    #[serde(default)]
    behaviour: serde_json::Map<String, Value>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BreakExecute {
    pub command: String,
    #[serde(default)]
    pub at_block: bool,
    #[serde(default)]
    pub console: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecorationPlacement {
    pub floor: bool,
    pub wall: bool,
    pub ceiling: bool,
}

#[derive(Debug)]
pub struct Decoration {
    pub size: Option<[f32; 2]>,
    pub scale: [f32; 3],
    pub glow: bool,
    pub waterlogged: bool,
    pub placement: DecorationPlacement,
    pub break_execute: Option<BreakExecute>,
    pub drops: bool,
    pub allow_adventure_mode: bool,
    pub container: Option<DecorationContainer>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecorationContainer {
    pub name: String,
    pub size: u8,
}

/// Fire chances of `filament:flammable`.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Flammable {
    #[serde(default = "spread")]
    pub spread: u8,
    #[serde(default = "burn")]
    pub burn: u8,
}

const fn spread() -> u8 {
    20
}
const fn burn() -> u8 {
    5
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AreaExecute {
    pub radius: u32,
    pub enabled: bool,
    pub interval: i32,
    pub enter_command: Option<String>,
    pub enter_commands: Option<Vec<String>>,
    pub repeat_command: Option<String>,
    pub repeat_commands: Option<Vec<String>>,
    pub exit_command: Option<String>,
    pub exit_commands: Option<Vec<String>>,
    pub at_block: bool,
    pub ignore_height: bool,
    pub console: bool,
}

impl Default for AreaExecute {
    fn default() -> Self {
        Self {
            radius: 16,
            enabled: true,
            interval: 40,
            enter_command: None,
            enter_commands: None,
            repeat_command: None,
            repeat_commands: None,
            exit_command: None,
            exit_commands: None,
            at_block: false,
            ignore_height: false,
            console: false,
        }
    }
}

#[derive(Debug)]
pub struct FilamentBlock {
    pub id: String,
    pub block_tags: Vec<String>,
    /// The block item's resource, used once block items are reproduced.
    pub item_resource: Option<Value>,
    pub models: Vec<(String, BlockModel)>,
    pub model_types: Option<ModelTypes>,
    pub properties: FilamentBlockProperties,
    pub horizontal_facing: bool,
    pub flammable: Option<Flammable>,
    pub area_execute: Option<AreaExecute>,
    pub decoration: Option<Decoration>,
}

impl FilamentBlock {
    pub(super) fn parse(bytes: &[u8]) -> Result<Self> {
        Self::from_raw(serde_json::from_slice(bytes)?)
    }

    pub(super) fn parse_decoration(bytes: &[u8]) -> Result<Self> {
        let mut raw: RawDecoration = serde_json::from_slice(bytes)?;
        let placement = serde_json::from_value(
            raw.properties
                .remove("placement")
                .ok_or("placement requerido")?,
        )?;
        match raw.properties.remove("display") {
            None => {}
            Some(Value::String(display)) if display == "fixed" => {}
            _ => return Err("display de decoración fuera del contrato: se requiere fixed".into()),
        }
        let scale: [f32; 3] = raw
            .properties
            .remove("scale")
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or([1.0; 3]);
        let glow = decoration_flag(&mut raw.properties, "glow")?;
        let drops = raw
            .properties
            .remove("drops")
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or(true);
        let allow_adventure_mode = decoration_flag(&mut raw.properties, "allow_adventure_mode")?;
        decoration_flag(&mut raw.properties, "use_item_particles")?;
        if raw
            .size
            .iter()
            .flatten()
            .chain(&scale)
            .any(|value| !value.is_finite() || *value <= 0.0)
        {
            return Err("dimensiones de decoración inválidas".into());
        }
        if !matches!(raw.item_resource.models.0.as_slice(), [(key, _)] if key == "default") {
            return Err("modelos de ítem de decoración fuera del contrato".into());
        }
        let waterlogged = remove_behaviour(&mut raw.behaviour, "waterloggable");
        if waterlogged
            .as_ref()
            .is_some_and(|data| !data.as_object().is_some_and(serde_json::Map::is_empty))
        {
            return Err("waterloggable de decoración fuera del contrato".into());
        }
        let rotating = remove_behaviour(&mut raw.behaviour, "rotating");
        if rotating
            .as_ref()
            .is_some_and(|value| value != &serde_json::json!({"smooth": false}))
        {
            return Err("rotación de decoración fuera del contrato".into());
        }
        let break_execute = remove_behaviour(&mut raw.behaviour, "break_execute")
            .map(serde_json::from_value)
            .transpose()?;
        let container: Option<DecorationContainer> =
            remove_behaviour(&mut raw.behaviour, "container")
                .map(serde_json::from_value)
                .transpose()?;
        if let Some(container) = &container
            && !matches!(container.size, 5 | 9 | 18 | 27 | 36 | 45 | 54)
        {
            return Err("tamaño de contenedor de decoración fuera del contrato".into());
        }
        let mut block = Self::from_raw(Raw {
            id: raw.id,
            block_tags: raw.block_tags,
            item_resource: None,
            block_resource: Resource {
                models: OrderedModels(Vec::new()),
            },
            block_model_type: None,
            properties: serde_json::from_value(Value::Object(raw.properties))?,
            behaviour: raw.behaviour,
        })?;
        block.horizontal_facing |= rotating.is_some();
        block.decoration = Some(Decoration {
            size: raw.size,
            scale,
            glow,
            waterlogged: waterlogged.is_some(),
            placement,
            break_execute,
            drops,
            allow_adventure_mode,
            container,
        });
        Ok(block)
    }

    fn from_raw(raw: Raw) -> Result<Self> {
        if !valid_resource_id(&raw.id) || !raw.id.contains(':') || raw.id.starts_with("minecraft:")
        {
            return Err(format!(
                "id {:?}: se requiere un bloque con namespace propio",
                raw.id
            )
            .into());
        }
        for tag in &raw.block_tags {
            if !valid_resource_id(tag) {
                return Err(format!("etiqueta de bloque inválida {tag:?}").into());
            }
        }
        if !valid_resource_id(&raw.properties.block_base) {
            return Err("block_base inválido".into());
        }
        if let Some(table) = &raw.properties.loot_table
            && !valid_resource_id(table)
        {
            return Err("loot_table inválida".into());
        }
        let mut horizontal_facing = false;
        let mut flammable = None;
        let mut area_execute = None;
        for (name, config) in raw.behaviour {
            match name.strip_prefix("filament:").unwrap_or(&name) {
                "horizontal_facing"
                    if config.as_object().is_some_and(serde_json::Map::is_empty) =>
                {
                    horizontal_facing = true;
                }
                "flammable" => {
                    flammable = Some(
                        serde_json::from_value(config).map_err(|e| format!("flammable: {e}"))?,
                    );
                }
                "area_execute" => {
                    area_execute = Some(
                        serde_json::from_value(config).map_err(|e| format!("area_execute: {e}"))?,
                    );
                }
                other => return Err(format!("comportamiento {other} fuera del contrato").into()),
            }
        }
        Ok(Self {
            id: raw.id,
            block_tags: raw.block_tags,
            item_resource: raw.item_resource,
            models: raw.block_resource.models.0,
            model_types: raw.block_model_type,
            properties: raw.properties,
            horizontal_facing,
            flammable,
            area_execute,
            decoration: None,
        })
    }

    /// The models in the order Filament requests their states. Filament copies each document
    /// into a `java.util.HashMap` to rename its keys, so the order is that map's iteration order.
    #[must_use]
    pub fn request_order(&self) -> Vec<&(String, BlockModel)> {
        let keys: Vec<&str> = self.models.iter().map(|(key, _)| key.as_str()).collect();
        java_hash_map_order(&keys)
            .into_iter()
            .map(|index| &self.models[index])
            .collect()
    }

    /// The Polymer model type of a `block_resource` key, `None` when Filament requests none.
    #[must_use]
    pub fn model_type(&self, key: &str) -> Option<String> {
        let raw = match (&self.model_types, key) {
            (None, _) => return None,
            (Some(ModelTypes::Single(single)), _) => single.as_str(),
            (Some(ModelTypes::ByState(_)), "default") => return None,
            (Some(ModelTypes::ByState(map)), state) => {
                map.get(state).map_or("full_block", String::as_str)
            }
        };
        Some(model_type_name(raw))
    }
}

fn decoration_flag(properties: &mut serde_json::Map<String, Value>, name: &str) -> Result<bool> {
    properties
        .remove(name)
        .map(serde_json::from_value)
        .transpose()
        .map(|value| value.unwrap_or(false))
        .map_err(Into::into)
}

fn remove_behaviour(behaviours: &mut serde_json::Map<String, Value>, name: &str) -> Option<Value> {
    behaviours
        .remove(name)
        .or_else(|| behaviours.remove(&format!("filament:{name}")))
}

/// `String.hashCode` over the UTF-16 code units.
fn java_string_hash(text: &str) -> i32 {
    text.encode_utf16().fold(0i32, |hash, unit| {
        hash.wrapping_mul(31).wrapping_add(i32::from(unit))
    })
}

/// Indices of `keys` in the iteration order of a `java.util.HashMap` filled in this order.
#[must_use]
pub fn java_hash_map_order(keys: &[&str]) -> Vec<usize> {
    // The default capacity of 16 doubles while the size exceeds the 0.75 load factor.
    let mut capacity = 16usize;
    while keys.len() * 4 > capacity * 3 {
        capacity *= 2;
    }
    let bucket = |key: &str| {
        let hash = java_string_hash(key) as u32;
        ((hash ^ (hash >> 16)) as usize) & (capacity - 1)
    };
    let mut order: Vec<usize> = (0..keys.len()).collect();
    // Within a bucket the entries keep their insertion order.
    order.sort_by_key(|&index| bucket(keys[index]));
    order
}

/// Polymer's enum name for a Filament model type, following Filament's aliases.
#[must_use]
pub fn model_type_name(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    match lower.as_str() {
        "transparent_block" => return "leaves".into(),
        "transparent_block_waterlogged" => return "leaves_waterlogged".into(),
        "biome_transparent_block" => return "biome_colored_leaves".into(),
        "biome_transparent_block_waterlogged" => return "biome_colored_leaves_waterlogged".into(),
        "top_slab_waterlogged" => return "slab_top_waterlogged".into(),
        "full_block" => return lower,
        _ => {}
    }
    if let Some(rest) = lower.strip_prefix("sculk_sensor_block_") {
        return format!("sculk_sensor_{rest}");
    }
    lower
        .strip_suffix("_block")
        .map_or(lower.clone(), str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_model_order_and_reads_behaviours() {
        let json = br#"{"id":"backrooms:bars","block_tags":["minecraft:blocks_motion_no_leaves"],
            "block_model_type":{"facing=south":"bars_north_south","facing=east":"bars_east_west"},
            "block_resource":{"models":{"facing=west":"backrooms:block/b","facing=north":
                {"model":"backrooms:block/a","y":90}}},
            "behaviour":{"filament:horizontal_facing":{},"filament:flammable":{}},
            "properties":{"block_base":"minecraft:iron_bars","destroy_time":-1}}"#;
        let block = FilamentBlock::parse(json).unwrap();
        assert_eq!(block.models[0].0, "facing=west");
        assert_eq!(block.models[1].1.y, 90);
        assert!(block.horizontal_facing);
        assert_eq!(
            block.flammable,
            Some(Flammable {
                spread: 20,
                burn: 5
            })
        );
        assert_eq!(
            block.model_type("facing=south").as_deref(),
            Some("bars_north_south")
        );
        assert_eq!(
            block.model_type("facing=west").as_deref(),
            Some("full_block")
        );
        assert_eq!(block.model_type("default"), None);
        assert_eq!(model_type_name("vines_block"), "vines");
        assert_eq!(model_type_name("transparent_block"), "leaves");
        assert_eq!(model_type_name("sculk_sensor_block"), "sculk_sensor");
    }

    #[test]
    fn follows_java_hash_map_order() {
        assert_eq!(java_string_hash("default"), 1_544_803_905);
        // Aria Backrooms' level_0_light lists west, north, south, east, default. Filament requested
        // south first in the Fabric reference.
        let keys = [
            "facing=west",
            "facing=north",
            "facing=south",
            "facing=east",
            "default",
        ];
        let order: Vec<&str> = java_hash_map_order(&keys)
            .into_iter()
            .map(|i| keys[i])
            .collect();
        assert_eq!(
            order,
            [
                "facing=south",
                "facing=east",
                "default",
                "facing=north",
                "facing=west"
            ]
        );
    }

    #[test]
    fn rejects_unknown_fields_behaviours_and_vanilla_ids() {
        let base = r#"{"id":"example:a","block_resource":{"models":{"default":"example:block/a"}},
            "block_model_type":"full_block","properties":{}"#;
        assert!(FilamentBlock::parse(format!("{base}}}").as_bytes()).is_ok());
        for (extra, expected) in [
            (
                r#","behaviour":{"filament:area_execute":{"radius":{"facing=north":5}}}"#,
                "area_execute",
            ),
            (r#","sound":"x""#, "sound"),
        ] {
            let error = FilamentBlock::parse(format!("{base}{extra}}}").as_bytes())
                .err()
                .unwrap()
                .to_string();
            assert!(error.contains(expected), "{error}");
        }
        let vanilla = base.replace("example:a", "minecraft:a");
        assert!(FilamentBlock::parse(format!("{vanilla}}}").as_bytes()).is_err());
    }
}
