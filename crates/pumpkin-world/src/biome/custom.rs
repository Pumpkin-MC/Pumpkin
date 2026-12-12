//! Names of biomes registered at runtime, so chunks can store them by name on disk.
//!
//! Chunks keep biomes as `u8` raw IDs. Vanilla IDs map to names through `pumpkin_data`, but
//! runtime biomes only exist in the server's dynamic registry, and their raw IDs depend on the
//! order they were registered in.

use std::collections::HashMap;
use std::sync::{LazyLock, RwLock};

#[derive(Default)]
struct CustomBiomes {
    startup_complete: bool,
    names: HashMap<u8, Box<str>>,
    ids: HashMap<Box<str>, u8>,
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
    let mut biomes = CustomBiomes::default();
    for (id, name) in entries {
        insert(&mut biomes, id, name);
    }
    let mut current = CUSTOM_BIOMES
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    biomes.startup_complete = current.startup_complete;
    *current = biomes;
}

/// After initial plugin loading, callers must not wait for a missing plugin forever.
pub fn finish_startup() {
    CUSTOM_BIOMES
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .startup_complete = true;
}

pub(crate) fn startup_complete() -> bool {
    CUSTOM_BIOMES
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .startup_complete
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
    }
    if let Some(old_id) = biomes.ids.insert(name.into(), id)
        && old_id != id
    {
        biomes.names.remove(&old_id);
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
