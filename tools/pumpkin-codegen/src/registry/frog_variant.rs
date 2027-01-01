use crate::assets::read_data_dir;
use crate::names;
use crate::registry::registry_enum::{RegistryEnum, SpawnCondition};
use std::collections::BTreeMap;

use proc_macro2::{Literal, TokenStream};
use quote::quote;
use serde::Deserialize;

/// The variant of frogs without a valid one, `FrogVariants.DEFAULT` in vanilla.
const DEFAULT: &str = "temperate";

#[derive(Deserialize)]
struct FrogVariantJson {
    asset_id: String,
    spawn_conditions: Vec<SpawnCondition>,
}

pub fn build() -> TokenStream {
    let variants: BTreeMap<String, FrogVariantJson> = read_data_dir("frog_variant");

    let default = names::pascal(DEFAULT);
    let from_id_arms = variants
        .keys()
        .enumerate()
        .filter(|(_, name)| *name != DEFAULT)
        .map(|(id, name)| {
            let id = Literal::usize_unsuffixed(id);
            let variant = names::pascal(name);
            quote! { #id => Self::#variant, }
        });
    let from_id = quote! {
        #[doc = "Returns the frog variant from numeric ID."]
        #[must_use]
        pub const fn from_id(id: u32) -> Self {
            match id {
                #(#from_id_arms)*
                _ => Self::#default,
            }
        }
    };

    RegistryEnum::new("FrogVariant", "frog variant", &variants)
        .default_entry(DEFAULT)
        .method(from_id)
        // TODO: this is the registry key, the asset id of the JSON is what `texture` returns.
        .str_getter(
            "asset_id",
            "Returns the fully-qualified asset id of the frog variant.",
            |name, _| format!("minecraft:{name}"),
        )
        .str_getter(
            "texture",
            "Returns the texture asset path for the frog variant.",
            |_, json| json.asset_id.clone(),
        )
        .biome_selector(|json| &json.spawn_conditions)
        .build()
}
