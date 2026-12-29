//! Names of biomes registered at runtime, so chunks can store them by name on disk.
//!
//! Chunks keep biomes as `u8` raw IDs. Vanilla IDs map to names through `pumpkin_data`, but
//! runtime biomes only exist in the server's dynamic registry, and their raw IDs depend on the
//! order they were registered in.

use std::collections::HashMap;
use std::sync::{LazyLock, RwLock};

use pumpkin_data::chunk::Biome;

#[derive(Default)]
struct CustomBiomes {
    names: HashMap<u8, Box<str>>,
    ids: HashMap<Box<str>, u8>,
    features_from: HashMap<u8, &'static Biome>,
}

static CUSTOM_BIOMES: LazyLock<RwLock<CustomBiomes>> = LazyLock::new(RwLock::default);

/// Records the namespaced `name` of a runtime biome with raw ID `id`.
pub fn register(id: u8, name: &str) {
    let mut biomes = CUSTOM_BIOMES
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    insert(&mut biomes, id, name);
}

/// Keep disk lookups in sync with the IDs assigned by the datapack registry.
pub fn replace<'a>(entries: impl Iterator<Item = (u8, &'a str)>) {
    let mut current = CUSTOM_BIOMES
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    current.replace(entries);
}

impl CustomBiomes {
    fn replace<'a>(&mut self, entries: impl Iterator<Item = (u8, &'a str)>) {
        let mut biomes = Self::default();
        for (id, name) in entries {
            insert(&mut biomes, id, name);
            // Plugins set these at runtime, so a reload must not drop them.
            if let Some(&biome) = self
                .ids
                .get(name)
                .and_then(|old_id| self.features_from.get(old_id))
            {
                biomes.features_from.insert(id, biome);
            }
        }
        *self = biomes;
    }
}

pub(crate) fn direct_bits() -> u8 {
    let biomes = CUSTOM_BIOMES
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let bits = crate::chunk::palette::VANILLA_BIOME_BITS;
    if biomes.names.keys().any(|&id| id >= (1 << bits)) {
        u8::BITS as u8
    } else {
        bits
    }
}

fn insert(biomes: &mut CustomBiomes, id: u8, name: &str) {
    if let Some(old_name) = biomes.names.insert(id, name.into())
        && old_name.as_ref() != name
    {
        biomes.ids.remove(&old_name);
        biomes.features_from.remove(&id);
    }
    if let Some(old_id) = biomes.ids.insert(name.into(), id)
        && old_id != id
    {
        biomes.names.remove(&old_id);
        if let Some(donor) = biomes.features_from.remove(&old_id) {
            biomes.features_from.insert(id, donor);
        }
    }
}

/// Returns the namespaced name of the runtime biome with raw ID `id`.
#[must_use]
pub fn name(id: u8) -> Option<Box<str>> {
    CUSTOM_BIOMES
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .names
        .get(&id)
        .cloned()
}

/// Resolves the name and binds the donor under one lock so reloads cannot reassign the ID in between.
#[must_use]
pub fn set_features_from(name: &str, biome: &'static Biome) -> bool {
    let mut biomes = CUSTOM_BIOMES
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(&id) = biomes.ids.get(name) else {
        return false;
    };
    biomes.features_from.insert(id, biome);
    true
}

/// The vanilla biome set with [`set_features_from`] for the runtime biome `id`.
#[must_use]
pub fn features_from(id: u8) -> Option<&'static Biome> {
    CUSTOM_BIOMES
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .features_from
        .get(&id)
        .copied()
}

/// Returns the raw ID of the runtime biome called `name` (namespaced).
#[must_use]
pub fn id(name: &str) -> Option<u8> {
    CUSTOM_BIOMES
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .ids
        .get(name)
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reload_moves_donors_with_biome_names() {
        let mut biomes = CustomBiomes::default();
        biomes.replace(std::iter::once((237, "test:valley")));
        biomes.features_from.insert(237, &Biome::DESERT);
        biomes.replace([(237, "test:other"), (238, "test:valley")].into_iter());
        assert_eq!(biomes.features_from.get(&238), Some(&&Biome::DESERT));
        assert!(!biomes.features_from.contains_key(&237));
    }
}
