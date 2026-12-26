use crate::assets::read_data_dir;
use crate::registry::registry_enum::{RegistryEnum, SpawnCondition};
use std::collections::BTreeMap;

use proc_macro2::TokenStream;
use serde::Deserialize;

#[derive(Deserialize)]
struct WolfVariantJson {
    assets: WolfAssetsJson,
    spawn_conditions: Vec<SpawnCondition>,
}

#[derive(Deserialize)]
struct WolfAssetsJson {
    angry: String,
    tame: String,
    wild: String,
}

pub fn build() -> TokenStream {
    let variants: BTreeMap<String, WolfVariantJson> = read_data_dir("wolf_variant");
    RegistryEnum::new("WolfVariant", "wolf variant", &variants)
        .repr_u8()
        // TODO: this is the registry key, wolf variants have no asset id of their own.
        .str_getter(
            "asset_id",
            "Returns the fully-qualified asset id of the wolf variant.",
            |name, _| format!("minecraft:{name}"),
        )
        .str_getter(
            "wild_texture",
            "Returns the wild texture asset path.",
            |_, json| json.assets.wild.clone(),
        )
        .str_getter(
            "tame_texture",
            "Returns the tame texture asset path.",
            |_, json| json.assets.tame.clone(),
        )
        .str_getter(
            "angry_texture",
            "Returns the angry texture asset path.",
            |_, json| json.assets.angry.clone(),
        )
        .biome_selector(|json| &json.spawn_conditions)
        .build()
}
