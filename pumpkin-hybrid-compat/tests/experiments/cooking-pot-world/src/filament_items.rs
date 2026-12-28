//! Registers Filament standalone items and how clients see them.
//!
//! Filament makes each definition's `components` the default components of a `SimpleItem`, and
//! Polymer sends clients `minecraft:paper` with the item's model. Components are decoded here with
//! the vanilla codec defaults, so an omitted field means what it means to vanilla.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::PathBuf;

use pumpkin_data::Item;
use pumpkin_data::client_items::ClientItem;
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::{
    ConsumableImpl, ConsumeAnimation, ConsumeEffect, DataComponentImpl, FoodImpl, IdOr, LoreImpl,
    StatusEffectInstance, UseCooldownImpl, UseRemainderImpl,
};
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::item_registry::ItemRegistration;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::Sound;
use pumpkin_hybrid_compat::worldgen::filament_item::FilamentItem;
use pumpkin_util::text::TextComponent;
use serde_json::{Map, Value};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Component = (DataComponent, Box<dyn DataComponentImpl>);

/// Vanilla `Util::makeDescriptionId` for an item.
fn item_name(id: &str) -> String {
    let (namespace, path) = id.split_once(':').expect("namespaced id");
    format!("item.{namespace}.{}", path.replace('/', "."))
}

fn object<'a>(value: &'a Value, what: &str) -> Result<&'a Map<String, Value>> {
    value
        .as_object()
        .ok_or_else(|| format!("{what}: se esperaba un objeto").into())
}

/// Rejects fields the decoder does not know, as the vanilla codec ignores none of them here.
fn only(map: &Map<String, Value>, fields: &[&str], what: &str) -> Result<()> {
    match map.keys().find(|key| !fields.contains(&key.as_str())) {
        Some(key) => Err(format!("{what}: campo {key} fuera del contrato").into()),
        None => Ok(()),
    }
}

fn float(map: &Map<String, Value>, key: &str, default: f32) -> Result<f32> {
    match map.get(key) {
        None => Ok(default),
        Some(value) => value
            .as_f64()
            .map(|value| value as f32)
            .filter(|value| value.is_finite())
            .ok_or_else(|| format!("{key}: se esperaba un número").into()),
    }
}

fn int(map: &Map<String, Value>, key: &str, default: i32) -> Result<i32> {
    match map.get(key) {
        None => Ok(default),
        Some(value) => value
            .as_i64()
            .and_then(|value| i32::try_from(value).ok())
            .ok_or_else(|| format!("{key}: se esperaba un entero").into()),
    }
}

fn boolean(map: &Map<String, Value>, key: &str, default: bool) -> Result<bool> {
    match map.get(key) {
        None => Ok(default),
        Some(value) => value
            .as_bool()
            .ok_or_else(|| format!("{key}: se esperaba un booleano").into()),
    }
}

fn namespaced(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

/// `SoundEvent.CODEC` for a registered sound referenced by ID.
fn sound(map: &Map<String, Value>, default: Sound) -> Result<IdOr<pumpkin_data::data_component_impl::SoundEvent>> {
    match map.get("sound") {
        None => Ok(IdOr::Id(default)),
        Some(Value::String(id)) => {
            let id = namespaced(id);
            let name = id.strip_prefix("minecraft:").ok_or("sonido fuera de minecraft")?;
            Sound::from_name(name)
                .map(IdOr::Id)
                .ok_or_else(|| format!("sonido desconocido {id}").into())
        }
        Some(_) => Err("sound: solo se admite el ID de un sonido registrado".into()),
    }
}

/// `MobEffectInstance.CODEC`.
fn effect(value: &Value) -> Result<StatusEffectInstance> {
    let map = object(value, "efecto")?;
    only(
        map,
        &["id", "amplifier", "duration", "ambient", "show_particles", "show_icon"],
        "efecto",
    )?;
    let id = namespaced(map.get("id").and_then(Value::as_str).ok_or("efecto sin id")?);
    if StatusEffect::from_minecraft_name(&id).is_none() {
        return Err(format!("efecto desconocido {id}").into());
    }
    let show_particles = boolean(map, "show_particles", true)?;
    Ok(StatusEffectInstance {
        effect_id: Cow::Owned(id),
        amplifier: int(map, "amplifier", 0)?,
        duration: int(map, "duration", 0)?,
        ambient: boolean(map, "ambient", false)?,
        show_particles,
        show_icon: boolean(map, "show_icon", show_particles)?,
    })
}

/// `ConsumeEffect.CODEC` for the effects the host applies.
fn consume_effect(value: &Value) -> Result<ConsumeEffect> {
    let map = object(value, "on_consume_effects")?;
    let kind = map.get("type").and_then(Value::as_str).ok_or("efecto de consumo sin type")?;
    match namespaced(kind).as_str() {
        "minecraft:apply_effects" => {
            only(map, &["type", "effects", "probability"], "apply_effects")?;
            let effects = map
                .get("effects")
                .and_then(Value::as_array)
                .ok_or("apply_effects sin effects")?
                .iter()
                .map(effect)
                .collect::<Result<Vec<_>>>()?;
            let probability = float(map, "probability", 1.0)?;
            if !(0.0..=1.0).contains(&probability) {
                return Err("probability fuera de 0..=1".into());
            }
            Ok(ConsumeEffect::ApplyEffects((Cow::Owned(effects), probability)))
        }
        "minecraft:clear_all_effects" => {
            only(map, &["type"], "clear_all_effects")?;
            Ok(ConsumeEffect::ClearAllEffects)
        }
        other => Err(format!("efecto de consumo {other} fuera del contrato").into()),
    }
}

/// Decodes one listed component with the vanilla codec.
fn component(id: &str, value: &Value) -> Result<Component> {
    match id {
        "minecraft:food" => {
            let map = object(value, id)?;
            only(map, &["nutrition", "saturation", "can_always_eat"], id)?;
            let nutrition = map
                .get("nutrition")
                .and_then(Value::as_i64)
                .and_then(|value| i32::try_from(value).ok())
                .filter(|value| *value >= 0)
                .ok_or("nutrition: se esperaba un entero no negativo")?;
            let saturation = map
                .get("saturation")
                .and_then(Value::as_f64)
                .ok_or("saturation requerido")? as f32;
            Ok((
                DataComponent::Food,
                FoodImpl {
                    nutrition,
                    saturation,
                    can_always_eat: boolean(map, "can_always_eat", false)?,
                }
                .to_dyn(),
            ))
        }
        "minecraft:consumable" => {
            let map = object(value, id)?;
            only(
                map,
                &["consume_seconds", "animation", "sound", "has_consume_particles", "on_consume_effects"],
                id,
            )?;
            let seconds = float(map, "consume_seconds", 1.6)?;
            if seconds < 0.0 {
                return Err("consume_seconds negativo".into());
            }
            let animation = match map.get("animation") {
                None => ConsumeAnimation::Eat,
                Some(Value::String(name)) => name
                    .parse()
                    .map_err(|()| format!("animación desconocida {name}"))?,
                Some(_) => return Err("animation: se esperaba un nombre".into()),
            };
            let effects = match map.get("on_consume_effects") {
                None => Vec::new(),
                Some(Value::Array(list)) => list.iter().map(consume_effect).collect::<Result<_>>()?,
                Some(_) => return Err("on_consume_effects: se esperaba una lista".into()),
            };
            Ok((
                DataComponent::Consumable,
                ConsumableImpl::new(
                    seconds,
                    animation,
                    sound(map, Sound::EntityGenericEat)?,
                    boolean(map, "has_consume_particles", true)?,
                    Cow::Owned(effects),
                )
                .to_dyn(),
            ))
        }
        "minecraft:lore" => {
            let lines = value.as_array().ok_or("lore: se esperaba una lista")?;
            if lines.len() > 256 {
                return Err("lore: más de 256 líneas".into());
            }
            let lines = lines
                .iter()
                .map(|line| serde_json::from_value::<TextComponent>(line.clone()))
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok((DataComponent::Lore, LoreImpl { lines }.to_dyn()))
        }
        "minecraft:use_remainder" => {
            // `ItemStack.CODEC`: the remainder is a stack with an ID and an optional count.
            let map = object(value, id)?;
            only(map, &["id", "count"], id)?;
            let item_id = namespaced(map.get("id").and_then(Value::as_str).ok_or("use_remainder sin id")?);
            let item = Item::from_registry_key(item_id.strip_prefix("minecraft:").unwrap_or(&item_id))
                .filter(|item| *item != &Item::AIR)
                .ok_or_else(|| format!("use_remainder: ítem desconocido {item_id}"))?;
            let count = u8::try_from(int(map, "count", 1)?)
                .ok()
                .filter(|count| (1..=99).contains(count))
                .ok_or("use_remainder: count fuera de 1..=99")?;
            Ok((
                DataComponent::UseRemainder,
                UseRemainderImpl {
                    remainder: Some(ItemStack::new(count, item)),
                }
                .to_dyn(),
            ))
        }
        "minecraft:use_cooldown" => {
            let map = object(value, id)?;
            only(map, &["seconds", "cooldown_group"], id)?;
            let seconds = map
                .get("seconds")
                .and_then(Value::as_f64)
                .map(|value| value as f32)
                .filter(|value| *value > 0.0)
                .ok_or("seconds: se esperaba un número positivo")?;
            let group = match map.get("cooldown_group") {
                None => None,
                Some(Value::String(group)) => Some(namespaced(group)),
                Some(_) => return Err("cooldown_group: se esperaba un ID".into()),
            };
            Ok((
                DataComponent::UseCooldown,
                UseCooldownImpl::new(seconds, group).to_dyn(),
            ))
        }
        other => Err(format!("componente {other} fuera del contrato").into()),
    }
}

/// Registers the items and returns how clients see them.
pub(super) fn register(jars: Vec<(PathBuf, BTreeMap<String, FilamentItem>)>) -> Result<Vec<(u16, ClientItem)>> {
    let mut definitions: BTreeMap<String, (PathBuf, FilamentItem)> = BTreeMap::new();
    for (jar, items) in jars {
        for (id, item) in items {
            if let Some((previous, _)) = definitions.get(&id) {
                return Err(format!("{}: {id} ya se declara en {}", jar.display(), previous.display()).into());
            }
            definitions.insert(id, (jar.clone(), item));
        }
    }
    let mut view = Vec::new();
    for (id, (jar, definition)) in definitions {
        let fail = |error: Box<dyn std::error::Error>| format!("{}: {id}: {error}", jar.display());
        let components = definition
            .components
            .iter()
            .map(|(name, value)| component(name, value).map_err(|e| format!("{name}: {e}").into()))
            .collect::<Result<Vec<_>>>()
            .map_err(fail)?;
        let item = Item::register_dynamic(ItemRegistration {
            key: definition.id.clone(),
            components,
            max_stack_size: Some(definition.stack_size),
        })
        .map_err(|e| fail(format!("{e:?}").into()))?;
        view.push((
            item.id,
            ClientItem {
                item: &Item::PAPER,
                model: definition.id.clone(),
                name: item_name(&definition.id),
            },
        ));
    }
    if !view.is_empty() {
        println!("Ítems Filament: {}", view.len());
    }
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_components_with_vanilla_defaults() {
        let (_, consumable) = component("minecraft:consumable", &json!({})).unwrap();
        let consumable = consumable.as_any().downcast_ref::<ConsumableImpl>().unwrap();
        assert_eq!(consumable.consume_seconds, 1.6);
        assert_eq!(consumable.animation, ConsumeAnimation::Eat);
        assert!(consumable.consume_particles);
        assert!(consumable.effects.is_empty());

        let (_, drink) = component(
            "minecraft:consumable",
            &json!({"animation": "drink", "sound": "minecraft:entity.generic.drink",
                    "on_consume_effects": [{"type": "minecraft:apply_effects",
                                            "effects": [{"id": "minecraft:slowness", "duration": 600}]}]}),
        )
        .unwrap();
        let drink = drink.as_any().downcast_ref::<ConsumableImpl>().unwrap();
        assert_eq!(drink.animation, ConsumeAnimation::Drink);
        let ConsumeEffect::ApplyEffects((effects, probability)) = &drink.effects[0] else {
            panic!("apply_effects");
        };
        assert_eq!(*probability, 1.0);
        assert_eq!(effects[0].effect_id, "minecraft:slowness");
        assert_eq!((effects[0].amplifier, effects[0].duration), (0, 600));
        assert!(effects[0].show_particles && effects[0].show_icon && !effects[0].ambient);

        let (_, food) = component("minecraft:food", &json!({"nutrition": 2, "saturation": 1.2})).unwrap();
        let food = food.as_any().downcast_ref::<FoodImpl>().unwrap();
        assert_eq!((food.nutrition, food.saturation, food.can_always_eat), (2, 1.2, false));

        let (_, remainder) = component("minecraft:use_remainder", &json!({"id": "minecraft:bowl"})).unwrap();
        let remainder = remainder.as_any().downcast_ref::<UseRemainderImpl>().unwrap();
        assert_eq!(remainder.remainder.as_ref().unwrap().item, &Item::BOWL);

        for (id, value) in [
            ("minecraft:consumable", json!({"on_consume_effects": [{"type": "minecraft:teleport_randomly"}]})),
            ("minecraft:consumable", json!({"animation": "dance"})),
            ("minecraft:food", json!({"nutrition": -1, "saturation": 1})),
            ("minecraft:use_remainder", json!({"id": "minecraft:not_an_item"})),
            ("minecraft:use_cooldown", json!({"seconds": 0})),
        ] {
            assert!(component(id, &value).is_err(), "{id} {value}");
        }
    }
}
