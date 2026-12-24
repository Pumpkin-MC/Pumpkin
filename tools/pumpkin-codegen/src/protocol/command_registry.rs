use crate::assets::read_json;
use crate::names;
use std::collections::BTreeMap;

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
        let path = names::bare(name);
        let ident = format_ident!("{}", path.replace('/', "_").to_shouty_snake_case());
        quote! { pub const #ident: i32 = #id; }
    });
    quote! { #(#constants)* }
}

pub fn build() -> TokenStream {
    let registries: CommandRegistries = read_json("command_registries.json");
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
