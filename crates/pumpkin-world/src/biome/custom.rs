//! Names of biomes registered at runtime, so chunks can store them by name on disk.
//!
//! Chunks keep biomes as `u8` raw IDs. Vanilla IDs map to names through `pumpkin_data`, but
//! runtime biomes only exist in the server's dynamic registry, and their raw IDs depend on the
//! order they were registered in.

use std::collections::HashMap;
use std::sync::{LazyLock, RwLock};

#[derive(Default)]
struct CustomBiomes {
    names: HashMap<u8, Box<str>>,
    ids: HashMap<Box<str>, u8>,
}

static CUSTOM_BIOMES: LazyLock<RwLock<CustomBiomes>> = LazyLock::new(RwLock::default);

/// Records the namespaced `name` of a runtime biome with raw ID `id`.
pub fn register(id: u8, name: &str) {
    let mut biomes = CUSTOM_BIOMES
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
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
