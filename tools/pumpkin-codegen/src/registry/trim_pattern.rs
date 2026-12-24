use crate::assets::read_data_dir;
use crate::registry::registry_enum::{RegistryEnum, Translation};
use std::collections::BTreeMap;

use proc_macro2::TokenStream;
use quote::quote;
use serde::Deserialize;

#[derive(Deserialize)]
struct TrimPatternJson {
    asset_id: String,
    #[serde(default)]
    decal: bool,
    description: Translation,
}

pub fn build() -> TokenStream {
    let patterns: BTreeMap<String, TrimPatternJson> = read_data_dir("trim_pattern");
    RegistryEnum::new("TrimPattern", "trim pattern", &patterns)
        .str_getter(
            "asset_id",
            "Returns the fully-qualified asset id of the trim pattern.",
            |_, json| json.asset_id.clone(),
        )
        .getter(
            "is_decal",
            "Returns whether this trim pattern is a decal.",
            quote! { bool },
            |_, json| {
                let decal = json.decal;
                quote! { #decal }
            },
        )
        .str_getter(
            "translation_key",
            "Returns the translation key describing this trim pattern.",
            |_, json| json.description.translate.clone().unwrap_or_default(),
        )
        .build()
}
