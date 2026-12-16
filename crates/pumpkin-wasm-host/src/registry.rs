//! Registry ids: the numbers registry values cross the plugin API as.
//!
//! An id is the number the server already uses for the entry internally, and both directions are
//! `pumpkin_data` lookups, so the host keeps no tables of its own.

use std::borrow::Cow;

use pumpkin_data::attributes::Attributes;
use pumpkin_data::biome::Biome;
use pumpkin_data::damage::DamageType;
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::game_rules::GameRule;
use pumpkin_data::item::Item;
use pumpkin_data::particle::Particle;
use pumpkin_data::potion::Potion;
use pumpkin_data::screen::WindowType;
use pumpkin_data::sound::Sound;
use pumpkin_data::statistic::{CustomStatistic, StatisticCategory};
use pumpkin_data::{Block, Enchantment};

use crate::pumpkin::plugin::registry::Host;
use crate::state::PluginHostState;

pub const ATTRIBUTE: &str = "minecraft:attribute";
pub const BLOCK: &str = "minecraft:block";
pub const CUSTOM_STAT: &str = "minecraft:custom_stat";
pub const DAMAGE_TYPE: &str = "minecraft:damage_type";
pub const DATA_COMPONENT_TYPE: &str = "minecraft:data_component_type";
pub const ENCHANTMENT: &str = "minecraft:enchantment";
pub const ENTITY_TYPE: &str = "minecraft:entity_type";
pub const GAME_EVENT: &str = "minecraft:game_event";
pub const GAME_RULE: &str = "minecraft:game_rule";
pub const ITEM: &str = "minecraft:item";
pub const MENU: &str = "minecraft:menu";
pub const PARTICLE_TYPE: &str = "minecraft:particle_type";
pub const POTION: &str = "minecraft:potion";
pub const SOUND_EVENT: &str = "minecraft:sound_event";
pub const STAT_TYPE: &str = "minecraft:stat_type";
pub const WORLDGEN_BIOME: &str = "minecraft:worldgen/biome";

fn qualified(key: &str) -> Cow<'_, str> {
    if key.contains(':') {
        key.into()
    } else {
        format!("minecraft:{key}").into()
    }
}

/// The id of `key` in `registry`, if the server has both.
#[must_use]
pub fn resolve(registry: &str, key: &str) -> Option<u32> {
    let key = qualified(key);
    let path = key.strip_prefix("minecraft:")?;
    match registry {
        ATTRIBUTE => Attributes::ALL
            .iter()
            .find(|attribute| attribute.name == key)
            .map(|attribute| u32::from(attribute.id)),
        BLOCK => Block::from_name(&key).map(|block| u32::from(block.id.as_u16())),
        CUSTOM_STAT => CustomStatistic::from_registry_key(path)
            .and_then(|statistic| u32::try_from(statistic as i32).ok()),
        DAMAGE_TYPE => DamageType::from_name(path).map(|damage_type| u32::from(damage_type.id)),
        // Only the namespaced form matches keys with a `/`, such as `villager/variant`.
        DATA_COMPONENT_TYPE => {
            DataComponent::try_from_name(&key).map(|component| u32::from(component.to_id()))
        }
        ENCHANTMENT => Enchantment::from_name(path).map(|enchantment| u32::from(enchantment.id)),
        ENTITY_TYPE => EntityType::from_name(path).map(|entity_type| u32::from(entity_type.id)),
        GAME_EVENT => GameEvent::from_name(path).map(|event| event as u32),
        GAME_RULE => GameRule::all()
            .iter()
            .position(|rule| rule.to_string() == path)
            .and_then(|index| u32::try_from(index).ok()),
        ITEM => Item::from_registry_key(path).map(|item| u32::from(item.id)),
        MENU => WindowType::from_name(path).map(|window_type| window_type as u32),
        PARTICLE_TYPE => Particle::from_name(path).map(|particle| u32::from(particle.to_id())),
        POTION => Potion::from_name(path).map(|potion| u32::from(potion.id)),
        SOUND_EVENT => Sound::from_name(path).map(|sound| sound as u32),
        STAT_TYPE => StatisticCategory::from_registry_key(path)
            .and_then(|category| u32::try_from(category as i32).ok()),
        WORLDGEN_BIOME => Biome::from_name(path).map(|biome| u32::from(biome.id)),
        _ => None,
    }
}

/// The namespaced key of `id` in `registry`, if the server has both.
#[must_use]
pub fn key_of(registry: &str, id: u32) -> Option<String> {
    let index = usize::try_from(id).ok();
    let name = match registry {
        ATTRIBUTE => Attributes::ALL
            .iter()
            .find(|attribute| u32::from(attribute.id) == id)
            .map(|attribute| attribute.name),
        BLOCK => Some(Block::from_id(pumpkin_data::BlockId::new(u16::try_from(id).ok()?)?).name),
        CUSTOM_STAT => {
            CustomStatistic::from_i32(i32::try_from(id).ok()?).map(CustomStatistic::registry_key)
        }
        DAMAGE_TYPE => DamageType::NAMES.get(index?).copied(),
        DATA_COMPONENT_TYPE => {
            DataComponent::try_from_id(u8::try_from(id).ok()?).map(DataComponent::to_name)
        }
        ENCHANTMENT => {
            Enchantment::from_id(u8::try_from(id).ok()?).map(|enchantment| enchantment.registry_key)
        }
        ENTITY_TYPE => EntityType::from_raw(u16::try_from(id).ok()?)
            .map(|entity_type| entity_type.resource_name),
        GAME_EVENT => GameEvent::from_id(id).map(|event| event.name()),
        GAME_RULE => {
            return GameRule::all()
                .get(index?)
                .map(|rule| format!("minecraft:{rule}"));
        }
        ITEM => Item::from_id(u16::try_from(id).ok()?).map(|item| item.registry_key),
        MENU => WindowType::from_id(id).map(WindowType::name),
        PARTICLE_TYPE => {
            Particle::from_id(u16::try_from(id).ok()?).map(|particle| particle.to_name())
        }
        POTION => Potion::from_id(u8::try_from(id).ok()?).map(|potion| potion.name),
        SOUND_EVENT => Sound::NAMES.get(index?).copied(),
        STAT_TYPE => StatisticCategory::from_i32(i32::try_from(id).ok()?)
            .map(StatisticCategory::registry_key),
        WORLDGEN_BIOME => Biome::from_id(u8::try_from(id).ok()?).map(|biome| biome.registry_id),
        _ => None,
    };
    name.map(|name| qualified(name).into_owned())
}

/// The id a value of `registry` crossed the API as, or a trap for a caller that made one up.
pub fn expect_id<T>(registry: &str, id: u32, value: Option<T>) -> wasmtime::Result<T> {
    value.ok_or_else(|| wasmtime::Error::msg(format!("{id} is no id in {registry}")))
}

impl Host for PluginHostState {
    fn resolve(&mut self, registry: String, key: String) -> wasmtime::Result<Option<u32>> {
        Ok(resolve(&registry, &key))
    }

    fn key_of(&mut self, registry: String, id: u32) -> wasmtime::Result<Option<String>> {
        Ok(key_of(&registry, id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGISTRIES: [&str; 16] = [
        ATTRIBUTE,
        BLOCK,
        CUSTOM_STAT,
        DAMAGE_TYPE,
        DATA_COMPONENT_TYPE,
        ENCHANTMENT,
        ENTITY_TYPE,
        GAME_EVENT,
        GAME_RULE,
        ITEM,
        MENU,
        PARTICLE_TYPE,
        POTION,
        SOUND_EVENT,
        STAT_TYPE,
        WORLDGEN_BIOME,
    ];

    // `resolve` and `key_of` read different lookups, which must agree on every entry.
    #[test]
    fn every_key_round_trips() {
        for registry in REGISTRIES {
            let mut keys = 0;
            for id in 0..=u32::from(u16::MAX) {
                if let Some(key) = key_of(registry, id) {
                    keys += 1;
                    assert_eq!(resolve(registry, &key), Some(id), "{key} in {registry}");
                }
            }
            assert!(keys > 0, "{registry} has no keys");
        }
    }
}
