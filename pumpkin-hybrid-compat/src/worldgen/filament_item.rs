//! Filament 1.8 standalone item definitions (`data/<namespace>/filament/item/`).
//!
//! Filament registers each definition as a `SimpleItem` whose default components are the listed
//! `components`, and Polymer shows clients `minecraft:paper` with the item's model. This module
//! reads the definitions without behaviours that the host reproduces.

use super::tags::valid_resource_id;
use crate::Result;
use serde::Deserialize;
use serde_json::Value;

/// Components a definition may list. The host decodes each with the vanilla codec defaults.
pub const ITEM_COMPONENTS: &[&str] = &[
    "minecraft:food",
    "minecraft:consumable",
    "minecraft:lore",
    "minecraft:use_remainder",
    "minecraft:use_cooldown",
];

#[derive(Debug)]
pub struct FilamentItem {
    pub id: String,
    /// The model of `item_resource`, which Filament publishes as the item's own `item_model`.
    pub model: String,
    pub stack_size: u8,
    /// Default components in definition order, with their `minecraft:` IDs.
    pub components: Vec<(String, Value)>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    id: String,
    #[serde(default)]
    item_tags: Vec<String>,
    item_resource: Resource,
    #[serde(default)]
    properties: Properties,
    #[serde(default)]
    behaviour: serde_json::Map<String, Value>,
    #[serde(default)]
    components: serde_json::Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resource {
    models: serde_json::Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Properties {
    #[serde(default = "stack")]
    stack_size: u8,
}

impl Default for Properties {
    fn default() -> Self {
        Self { stack_size: stack() }
    }
}

const fn stack() -> u8 {
    64
}

impl FilamentItem {
    pub(super) fn parse(bytes: &[u8]) -> Result<Self> {
        let raw: Raw = serde_json::from_slice(bytes)?;
        if !valid_resource_id(&raw.id) || !raw.id.contains(':') || raw.id.starts_with("minecraft:")
        {
            return Err(format!("id {:?}: se requiere un ítem con namespace propio", raw.id).into());
        }
        if !raw.item_tags.is_empty() {
            return Err("item_tags fuera del contrato".into());
        }
        if let Some(name) = raw.behaviour.keys().next() {
            return Err(format!("comportamiento {name} fuera del contrato").into());
        }
        if !(1..=99).contains(&raw.properties.stack_size) {
            return Err("stack_size fuera de 1..=99".into());
        }
        let model = match raw.item_resource.models.into_iter().collect::<Vec<_>>().as_slice() {
            [(key, Value::String(model))] if key == "default" && valid_resource_id(model) => {
                model.clone()
            }
            _ => return Err("modelos de ítem fuera del contrato".into()),
        };
        let mut components = Vec::new();
        for (name, value) in raw.components {
            let id = if name.contains(':') {
                name
            } else {
                format!("minecraft:{name}")
            };
            if !ITEM_COMPONENTS.contains(&id.as_str()) {
                return Err(format!("componente {id} fuera del contrato").into());
            }
            if components.iter().any(|(other, _)| *other == id) {
                return Err(format!("componente {id} duplicado").into());
            }
            components.push((id, value));
        }
        Ok(Self {
            id: raw.id,
            model,
            stack_size: raw.properties.stack_size,
            components,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_components_in_order_and_rejects_behaviours() {
        let item = FilamentItem::parse(
            br#"{"id":"backrooms:sculk_stew","item_resource":{"models":{"default":"backrooms:item/sculk_stew"}},
                "behaviour":{},"components":{"minecraft:consumable":{},"food":{"nutrition":5,"saturation":6.0}},
                "item_tags":[],"properties":{"stack_size":16}}"#,
        )
        .unwrap();
        assert_eq!(item.id, "backrooms:sculk_stew");
        assert_eq!(item.model, "backrooms:item/sculk_stew");
        assert_eq!(item.stack_size, 16);
        let names: Vec<_> = item.components.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(names, ["minecraft:consumable", "minecraft:food"]);

        let plain = FilamentItem::parse(
            br#"{"id":"a:b","item_resource":{"models":{"default":"a:item/b"}}}"#,
        )
        .unwrap();
        assert_eq!(plain.stack_size, 64);
        assert!(plain.components.is_empty());

        for bad in [
            r#"{"id":"a:b","item_resource":{"models":{"default":"a:item/b"}},"behaviour":{"filament:snowball":{}}}"#,
            r#"{"id":"a:b","item_resource":{"models":{"default":"a:item/b"}},"vanilla_item":"minecraft:stick"}"#,
            r#"{"id":"a:b","item_resource":{"models":{"default":"a:item/b"}},"components":{"minecraft:tool":{}}}"#,
            r#"{"id":"a:b","item_resource":{"models":{"default":"a:item/b"}},"item_tags":["a:t"]}"#,
            r#"{"id":"minecraft:b","item_resource":{"models":{"default":"a:item/b"}}}"#,
            r#"{"id":"a:b","item_resource":{"models":{"default":"a:item/b","x":"a:item/c"}}}"#,
        ] {
            assert!(FilamentItem::parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }
}
