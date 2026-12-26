use std::collections::BTreeMap;
use std::fs;

use heck::ToShoutySnakeCase;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use serde::Deserialize;

#[derive(Deserialize)]
struct CommandRegistries {
    argument_type: BTreeMap<String, i32>,
    suggestion_type: BTreeMap<String, i32>,
    context_key_set: BTreeMap<String, i32>,
}

fn id_constants(ids: &BTreeMap<String, i32>) -> TokenStream {
    let constants = ids.iter().map(|(name, id)| {
        let path = name.strip_prefix("minecraft:").unwrap_or(name);
        let ident = format_ident!("{}", path.replace('/', "_").to_shouty_snake_case());
        quote! { pub const #ident: i32 = #id; }
    });
    quote! { #(#constants)* }
}

pub fn build() -> TokenStream {
    let registries: CommandRegistries =
        serde_json::from_str(&fs::read_to_string("../../assets/command_registries.json").unwrap())
            .expect("Failed to parse command_registries.json");
    let argument_types = id_constants(&registries.argument_type);
    let suggestion_types = id_constants(&registries.suggestion_type);
    let context_key_sets = id_constants(&registries.context_key_set);

    quote! {
        pub mod argument_type {
            #argument_types
        }

        pub mod suggestion_type {
            #suggestion_types
        }

        pub mod context_key_set {
            #context_key_sets
        }
    }
}
