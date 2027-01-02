use crate::assets::read_data_dir;
use crate::names;
use crate::registry::registry_enum::RegistryEnum;
use std::collections::BTreeMap;

use proc_macro2::TokenStream;
use quote::quote;
use serde::Deserialize;

#[derive(Deserialize)]
struct CatVariantJson {
    asset_id: String,
    #[serde(default)]
    spawn_conditions: Vec<SpawnSelectorJson>,
}

#[derive(Deserialize)]
struct SpawnSelectorJson {
    priority: i32,
    #[serde(default)]
    condition: Option<SpawnConditionJson>,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum SpawnConditionJson {
    #[serde(rename = "minecraft:structure")]
    Structure { structures: String },
    #[serde(rename = "minecraft:moon_brightness")]
    MoonBrightness { range: DoubleRangeJson },
}

#[derive(Deserialize)]
#[serde(untagged)]
enum DoubleRangeJson {
    Exact(f64),
    Bounds {
        #[serde(default)]
        min: Option<f64>,
        #[serde(default)]
        max: Option<f64>,
    },
}

fn condition_tokens(condition: &SpawnConditionJson) -> TokenStream {
    match condition {
        SpawnConditionJson::Structure { structures } => {
            assert!(
                structures.starts_with('#'),
                "cat_variant structure condition must be a tag: {structures}"
            );
            let tag_ident = names::tag(structures);
            quote! { CatSpawnCondition::Structure(&crate::tag::WorldgenStructure::#tag_ident) }
        }
        SpawnConditionJson::MoonBrightness { range } => {
            let (min, max) = match *range {
                DoubleRangeJson::Exact(v) => (Some(v), Some(v)),
                DoubleRangeJson::Bounds { min, max } => (min, max),
            };
            let min = names::option(min);
            let max = names::option(max);
            quote! { CatSpawnCondition::MoonBrightness { min: #min, max: #max } }
        }
    }
}

pub fn build() -> TokenStream {
    let variants: BTreeMap<String, CatVariantJson> = read_data_dir("cat_variant");
    let cat_variant = RegistryEnum::new("CatVariant", "cat variant", &variants)
        .repr_u8()
        // TODO: this is the registry key, the asset id of the JSON is what `texture` returns.
        .str_getter(
            "asset_id",
            "Returns the fully-qualified asset id of the cat variant.",
            |name, _| format!("minecraft:{name}"),
        )
        .str_getter(
            "texture",
            "Returns the texture asset path for the cat variant.",
            |_, json| json.asset_id.clone(),
        )
        .getter(
            "spawn_selectors",
            "Returns the spawn selectors of the cat variant, from its `spawn_conditions`.",
            quote! { &'static [CatSpawnSelector] },
            |_, json| {
                let selectors = json.spawn_conditions.iter().map(|selector| {
                    let priority = selector.priority;
                    let condition =
                        names::option(selector.condition.as_ref().map(condition_tokens));
                    quote! { CatSpawnSelector { priority: #priority, condition: #condition } }
                });
                quote! { &[#(#selectors,)*] }
            },
        )
        .build();

    quote! {
        #[derive(Clone, Copy, PartialEq, Debug)]
        pub enum CatSpawnCondition {
            Structure(&'static crate::tag::Tag),
            MoonBrightness { min: Option<f64>, max: Option<f64> },
        }

        #[derive(Clone, Copy, PartialEq, Debug)]
        pub struct CatSpawnSelector {
            pub priority: i32,
            pub condition: Option<CatSpawnCondition>,
        }

        #cat_variant
    }
}
