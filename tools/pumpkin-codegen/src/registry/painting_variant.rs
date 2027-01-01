use crate::assets::read_data_dir;
use crate::names;
use crate::registry::registry_enum::{RegistryEnum, Translation};
use std::collections::BTreeMap;

use proc_macro2::TokenStream;
use quote::quote;
use serde::Deserialize;

#[derive(Deserialize)]
struct PaintingJson {
    asset_id: String,
    height: u32,
    width: u32,
    title: Translation,
    author: Option<Translation>,
}

pub fn build() -> TokenStream {
    let paintings: BTreeMap<String, PaintingJson> = read_data_dir("painting_variant");

    RegistryEnum::new("PaintingVariant", "painting variant", &paintings)
        .str_getter(
            "asset_id",
            "Returns the fully-qualified asset id of the painting variant.",
            |_, json| json.asset_id.clone(),
        )
        .getter(
            "width",
            "Returns the width of the painting in blocks.",
            quote! { u32 },
            |_, json| {
                let width = json.width;
                quote! { #width }
            },
        )
        .getter(
            "height",
            "Returns the height of the painting in blocks.",
            quote! { u32 },
            |_, json| {
                let height = json.height;
                quote! { #height }
            },
        )
        .str_getter(
            "title",
            "Returns the translation key for the title of the painting.",
            |_, json| json.title.translate.clone(),
        )
        .getter(
            "author",
            "Returns the translation key for the author of the painting, if any.",
            quote! { Option<&'static str> },
            |_, json| {
                let author = json.author.as_ref();
                names::option(author.map(|author| &author.translate))
            },
        )
        .build()
}
