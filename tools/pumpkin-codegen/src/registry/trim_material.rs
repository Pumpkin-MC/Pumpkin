use crate::assets::read_data_dir;
use crate::registry::registry_enum::RegistryEnum;
use std::collections::BTreeMap;

use proc_macro2::TokenStream;
use serde::Deserialize;

#[derive(Deserialize)]
struct TrimMaterialJson {
    description: TrimDescriptionJson,
    palette_id: String,
}

#[derive(Deserialize)]
struct TrimDescriptionJson {
    color: Option<String>,
    translate: Option<String>,
}

pub fn build() -> TokenStream {
    let materials: BTreeMap<String, TrimMaterialJson> = read_data_dir("trim_material");
    RegistryEnum::new("TrimMaterial", "trim material", &materials)
        .str_getter(
            "asset_id",
            "Returns the fully-qualified asset id of the trim material.",
            |name, _| format!("minecraft:{name}"),
        )
        .str_getter(
            "palette_id",
            "Returns the palette id for texture styling.",
            |_, json| json.palette_id.clone(),
        )
        .str_getter(
            "color",
            "Returns the hex color code for this material.",
            |_, json| json.description.color.clone().unwrap_or_default(),
        )
        .str_getter(
            "translation_key",
            "Returns the translation key describing this trim material.",
            |_, json| json.description.translate.clone().unwrap_or_default(),
        )
        .build()
}
