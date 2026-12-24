use crate::assets::read_data_dir;
use crate::registry::registry_enum::RegistryEnum;
use std::collections::BTreeMap;

use proc_macro2::TokenStream;
use serde::Deserialize;

#[derive(Deserialize)]
struct BannerPatternJson {
    asset_id: String,
    translation_key: String,
}

pub fn build() -> TokenStream {
    let patterns: BTreeMap<String, BannerPatternJson> = read_data_dir("banner_pattern");
    RegistryEnum::new("BannerPattern", "banner pattern", &patterns)
        .str_getter(
            "asset_id",
            "Returns the fully-qualified asset id of the banner pattern.",
            |_, json| json.asset_id.clone(),
        )
        .str_getter(
            "translation_key",
            "Returns the translation key describing this banner pattern.",
            |_, json| json.translation_key.clone(),
        )
        .build()
}
