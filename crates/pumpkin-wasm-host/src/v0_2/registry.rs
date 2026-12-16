//! API v0.2's registry enums, converted through the key lists they were generated from.
//!
//! `v0.2/registries.json` holds each registry's keys in the order of its v0.2 enum's cases, as
//! Minecraft 26.4 had them. It never changes, so a case always names the same key. Converting
//! goes through the key to the server's current id, so a Minecraft update can't shift a case onto
//! another entry. An entry added later has no case, and a key the server no longer has can't be
//! raised.

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::de::DeserializeOwned;
use serde::de::value::{Error, U32Deserializer};

use super::uplift::Uplift;
use crate::bindings::v0_2::pumpkin::plugin::{
    attributes::Attribute,
    biomes::Biome,
    damage_types::DamageType,
    data_components::DataComponent,
    entity_types::EntityType,
    game_rules::GameRule,
    particles::Particle,
    screens::Screen,
    sounds::Sound,
    statistics::{CustomStatistic, StatisticCategory},
};
use crate::registry::{
    self, ATTRIBUTE, CUSTOM_STAT, DAMAGE_TYPE, DATA_COMPONENT_TYPE, ENCHANTMENT, ENTITY_TYPE,
    GAME_RULE, MENU, PARTICLE_TYPE, SOUND_EVENT, STAT_TYPE, WORLDGEN_BIOME,
};

const KEY_LISTS: &str = include_str!("../../../pumpkin-plugin-wit/v0.2/registries.json");

/// One registry's v0.2 cases, by position, and the server's current ids for them.
struct Cases {
    keys: Vec<String>,
    ids: Vec<Option<u32>>,
    positions: HashMap<u32, usize>,
}

static CASES: LazyLock<HashMap<String, Cases>> = LazyLock::new(|| {
    let lists: HashMap<String, Vec<String>> = match serde_json::from_str(KEY_LISTS) {
        Ok(lists) => lists,
        Err(error) => {
            tracing::error!("Plugin API v0.2 registry key lists are malformed: {error}");
            return HashMap::new();
        }
    };
    lists
        .into_iter()
        .map(|(name, keys)| {
            let ids: Vec<_> = keys
                .iter()
                .map(|key| registry::resolve(&name, key))
                .collect();
            let positions = ids
                .iter()
                .enumerate()
                .filter_map(|(position, id)| Some(((*id)?, position)))
                .collect();
            (
                name,
                Cases {
                    keys,
                    ids,
                    positions,
                },
            )
        })
        .collect()
});

/// The server's id for case `position` of `registry`'s v0.2 enum.
fn raise_case(registry: &str, position: usize) -> wasmtime::Result<u32> {
    let cases = CASES.get(registry);
    cases
        .and_then(|cases| *cases.ids.get(position)?)
        .ok_or_else(|| {
            let key = cases.and_then(|cases| cases.keys.get(position));
            wasmtime::Error::msg(format!(
                "{} is not in {registry} anymore",
                key.map_or("the case", String::as_str)
            ))
        })
}

/// The v0.2 case naming the entry `id` of `registry`.
fn lower_case<E: DeserializeOwned>(registry: &str, id: u32) -> wasmtime::Result<E> {
    let position = CASES
        .get(registry)
        .and_then(|cases| cases.positions.get(&id))
        .and_then(|&position| u32::try_from(position).ok())
        .ok_or_else(|| {
            let key = registry::key_of(registry, id);
            wasmtime::Error::msg(format!(
                "{} in {registry} has no case in API v0.2",
                key.as_deref().unwrap_or("the entry")
            ))
        })?;
    // Serde numbers an enum's variants in declaration order, which is WIT case order.
    E::deserialize(U32Deserializer::<Error>::new(position)).map_err(wasmtime::Error::msg)
}

/// Ties each v0.2 registry enum to the registry its cases name.
macro_rules! registry_enums {
    ($($ty:ty => $registry:expr),* $(,)?) => {
        $(impl Uplift for $ty {
            type V0_3 = u32;

            fn raise(self) -> wasmtime::Result<u32> {
                raise_case($registry, self as usize)
            }

            fn lower(id: u32) -> wasmtime::Result<Self> {
                lower_case($registry, id)
            }
        })*

        #[cfg(test)]
        const ENUMS: &[(&str, fn(usize) -> Option<usize>)] = &[$((
            $registry,
            |position| {
                let position = u32::try_from(position).ok()?;
                <$ty as serde::Deserialize>::deserialize(U32Deserializer::<Error>::new(position))
                    .ok()
                    .map(|case| case as usize)
            },
        )),*];
    };
}

registry_enums! {
    Attribute => ATTRIBUTE,
    Biome => WORLDGEN_BIOME,
    CustomStatistic => CUSTOM_STAT,
    DamageType => DAMAGE_TYPE,
    DataComponent => DATA_COMPONENT_TYPE,
    super::Enchantment => ENCHANTMENT,
    EntityType => ENTITY_TYPE,
    GameRule => GAME_RULE,
    Particle => PARTICLE_TYPE,
    Screen => MENU,
    Sound => SOUND_EVENT,
    StatisticCategory => STAT_TYPE,
}

#[cfg(test)]
mod tests {
    use super::*;

    // Each list must have exactly one key per case of its enum, in case order.
    #[test]
    fn key_lists_match_the_enums() {
        assert_eq!(
            CASES.len(),
            ENUMS.len(),
            "a key list without an enum, or the reverse"
        );
        for &(registry, case_at) in ENUMS {
            let cases = CASES
                .get(registry)
                .unwrap_or_else(|| panic!("no key list for {registry}"));
            for position in 0..cases.keys.len() {
                assert_eq!(
                    case_at(position),
                    Some(position),
                    "case {position} of {registry}"
                );
            }
            assert_eq!(
                case_at(cases.keys.len()),
                None,
                "{registry} has more cases than keys"
            );
        }
    }

    // A Minecraft update that removes or renames an entry v0.2 has a case for fails here, rather
    // than in a v0.2 plugin that uses the case.
    #[test]
    fn every_v0_2_case_still_resolves() {
        for (registry, cases) in CASES.iter() {
            for (key, id) in cases.keys.iter().zip(&cases.ids) {
                assert!(
                    id.is_some(),
                    "{key} is in v0.2's {registry} but not in the server"
                );
            }
        }
    }
}
