use crate::assets::{read_data_dir, read_data_json};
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
    title: Option<Translation>,
    author: Option<Translation>,
}

#[derive(Deserialize)]
struct TagJson {
    values: Vec<String>,
}

pub fn build() -> TokenStream {
    let TagJson { values: placeable } = read_data_json("tags/painting_variant/placeable.json");
    let is_placeable = |name: &str| placeable.iter().any(|id| names::bare(id) == name);
    let paintings: BTreeMap<String, PaintingJson> = read_data_dir("painting_variant");

    let placeable_variants = paintings
        .keys()
        .filter(|name| is_placeable(name))
        .map(|name| names::pascal(name));
    let all_placeable = quote! {
        #[doc = "Returns all placeable painting variants."]
        #[must_use]
        pub const fn all_placeable() -> &'static [Self] {
            &[#(Self::#placeable_variants),*]
        }
    };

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
            |_, json| {
                let title = json.title.as_ref();
                title.and_then(|title| title.translate.clone()).unwrap_or_default()
            },
        )
        .getter(
            "author",
            "Returns the translation key for the author of the painting, if any.",
            quote! { Option<&'static str> },
            |_, json| {
                let author = json.author.as_ref();
                names::option(author.and_then(|author| author.translate.as_deref()))
            },
        )
        .getter(
            "is_placeable",
            "Returns whether this painting variant is placeable in survival mode (in `#minecraft:placeable`).",
            quote! { bool },
            |name, _| {
                let placeable = is_placeable(name);
                quote! { #placeable }
            },
        )
        .method(all_placeable)
        .build()
}
