use crate::assets::read_data_dir;
use crate::registry::registry_enum::RegistryEnum;
use std::collections::BTreeMap;

use proc_macro2::TokenStream;
use serde::Deserialize;

#[derive(Deserialize)]
struct DecoratedPotPatternJson {
    asset_id: String,
}

pub fn build() -> TokenStream {
    let patterns: BTreeMap<String, DecoratedPotPatternJson> =
        read_data_dir("decorated_pot_pattern");
    RegistryEnum::new("DecoratedPotPattern", "decorated pot pattern", &patterns)
        .str_getter(
            "asset_id",
            "Returns the fully-qualified asset id of the decorated pot pattern.",
            |_, json| json.asset_id.clone(),
        )
        .build()
}
