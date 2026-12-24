use crate::assets::{data_path, files_in, include_path};
use std::collections::BTreeMap;

use proc_macro2::TokenStream;
use quote::quote;

pub fn build() -> TokenStream {
    let int_providers = providers("context_int_provider");
    let float_providers = providers("context_float_provider");

    let mut int_arms = Vec::new();
    for (qualified, (bare, rel_path)) in &int_providers {
        int_arms.push(quote! {
            #qualified | #bare => Some(include_str!(#rel_path)),
        });
    }

    let mut float_arms = Vec::new();
    for (qualified, (bare, rel_path)) in &float_providers {
        float_arms.push(quote! {
            #qualified | #bare => Some(include_str!(#rel_path)),
        });
    }

    let int_names: Vec<&str> = int_providers.keys().map(String::as_str).collect();
    let float_names: Vec<&str> = float_providers.keys().map(String::as_str).collect();

    quote! {
        #[allow(clippy::too_many_lines)]
        #[allow(clippy::match_same_arms)]
        #[allow(clippy::missing_const_for_fn)]
        #[allow(clippy::match_single_binding)]
        #[must_use]
        pub fn get_context_int_provider_json(id: &str) -> Option<&'static str> {
            match id {
                #( #int_arms )*
                _ => None,
            }
        }

        #[allow(clippy::too_many_lines)]
        #[allow(clippy::match_same_arms)]
        #[allow(clippy::missing_const_for_fn)]
        #[allow(clippy::match_single_binding)]
        #[must_use]
        pub fn get_context_float_provider_json(id: &str) -> Option<&'static str> {
            match id {
                #( #float_arms )*
                _ => None,
            }
        }

        #[must_use]
        #[allow(clippy::too_many_lines, clippy::large_stack_arrays)]
        pub const fn all_context_int_provider_names() -> &'static [&'static str] {
            &[
                #( #int_names ),*
            ]
        }

        #[must_use]
        #[allow(clippy::too_many_lines, clippy::large_stack_arrays)]
        pub const fn all_context_float_provider_names() -> &'static [&'static str] {
            &[
                #( #float_names ),*
            ]
        }
    }
}

fn providers(dir: &str) -> BTreeMap<String, (String, String)> {
    files_in(&data_path(dir), "json")
        .into_iter()
        .map(|file| {
            (
                format!("minecraft:{}", file.id),
                (file.id, include_path(&file.path)),
            )
        })
        .collect()
}
